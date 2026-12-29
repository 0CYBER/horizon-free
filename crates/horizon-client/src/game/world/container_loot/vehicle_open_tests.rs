use super::{Arc, CartKind, Game, Minecart, Mutex, PendingContainerLoot, TABLE, Tag, Vec3, count};
use crate::game::{Screen, boats::Boat, minecarts::CART_KEY_Y};
use horizon_client::{first_person::Hand, items::ItemStack, motion::PlayerMotion};
use mod_api::{Flow, Hooks, ModEntry, ServerHost};

#[derive(Clone, Copy, Default)]
enum Decision {
    #[default]
    Allow,
    VetoFirst,
    VetoSecond,
    VetoScreen,
    Discard(u32),
}

#[derive(Default)]
struct State {
    decision: Decision,
    attempts: Vec<(u128, String)>,
    sequence: Vec<&'static str>,
    rolls: Vec<(Option<u32>, Option<u128>)>,
}

#[derive(Clone, Default)]
struct Watch(Arc<Mutex<State>>);

#[mod_api::__subscriptions]
impl Hooks for Watch {
    fn container_opened(
        &self,
        _: &mut dyn ServerHost,
        event: &mut mod_api::ContainerOpenedEvent<'_>,
    ) -> Flow {
        assert_eq!(event.pos, None);
        let mut state = self.0.lock().unwrap();
        state.sequence.push("first");
        state.attempts.push((event.player, event.kind.to_owned()));
        if matches!(state.decision, Decision::VetoFirst) {
            return Flow::Cancel;
        }
        Flow::Continue
    }

    fn container_opening(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::ContainerOpeningEvent<'_>,
    ) -> Flow {
        assert_eq!((event.pos, event.menu_owner), (None, None));
        let decision = {
            let mut state = self.0.lock().unwrap();
            state.sequence.push("second");
            state.decision
        };
        match decision {
            Decision::VetoSecond => return Flow::Cancel,
            Decision::Discard(id) => assert!(host.entity(id).unwrap().discard(host)),
            _ => {}
        }
        Flow::Continue
    }

    fn screen_opening(
        &self,
        _: &dyn mod_api::ClientHost,
        event: &mut mod_api::ScreenOpeningEvent<'_>,
    ) -> Option<mod_api::ScreenOpening> {
        let mut state = self.0.lock().unwrap();
        if event.new.id == "inventory" && matches!(state.decision, Decision::VetoScreen) {
            state.sequence.push("veto");
            return Some(mod_api::ScreenOpening::Cancel);
        }
        None
    }

    fn container_loot_filled(
        &self,
        _: &dyn mod_api::LevelHost,
        event: &mut mod_api::ContainerLootFilledEvent<'_>,
    ) {
        let mut state = self.0.lock().unwrap();
        state.sequence.push("loot");
        state
            .rolls
            .push((event.context.entity, event.context.opener));
    }

    fn player_container_open(
        &self,
        _: &mut dyn ServerHost,
        _: &mut mod_api::PlayerContainerOpenEvent<'_>,
    ) {
        self.0.lock().unwrap().sequence.push("menu");
    }

    fn vanilla_game_event(
        &self,
        _: &mut dyn ServerHost,
        event: &mut mod_api::VanillaGameEventEvent<'_>,
    ) -> Flow {
        if event.event == "minecraft:container_open" {
            self.0.lock().unwrap().sequence.push("event");
        }
        Flow::Continue
    }
}

impl Watch {
    fn decide(&self, decision: Decision) {
        *self.0.lock().unwrap() = State {
            decision,
            ..Default::default()
        };
    }

    fn expect(&self, player: u128, menu: &str, sequence: &[&str]) {
        let state = self.0.lock().unwrap();
        assert_eq!(state.sequence, sequence);
        assert_eq!(state.attempts, [(player, menu.to_owned())]);
    }
}

const CHEST: u32 = 6100;
const HOPPER: u32 = 6101;
const BOAT: u32 = 6102;
const ROWS: &str = "minecraft:generic_9x3";

fn key(id: u32) -> (i32, i32, i32) {
    (i32::MAX - 15, CART_KEY_Y, id as i32)
}

fn pending(game: &Game<'_>, id: u32) -> bool {
    if id == BOAT {
        game.boat_loot_pending(id)
    } else {
        game.carts
            .iter()
            .find(|c| c.id == id)
            .unwrap()
            .loot
            .is_some()
    }
}

fn click(game: &mut Game<'_>, conn: u32, id: u32, spectator: bool) {
    let hub = &mut game.lan.as_mut().unwrap().hub;
    hub.update_guest(conn, |g| {
        g.sneaking = id == BOAT && !spectator;
        g.game_mode = if spectator { 3 } else { 0 };
        g.abilities.update_for_mode(g.game_mode);
    })
    .unwrap();
    let gi = hub.guests.iter().position(|g| g.conn == conn).unwrap();
    assert_eq!(
        game.guest_interact(conn, gi, id as i32, Hand::Main, [0.0, 0.4, 0.0]),
        Ok(!spectator)
    );
}

fn window(game: &Game<'_>, conn: u32) -> Option<i32> {
    Some(game.lan.as_ref()?.hub.guest(conn)?.menu.as_ref()?.window)
}

pub(super) fn exercise(game: &mut Game<'_>) {
    game.options.dedicated = Some(Vec::new());
    let _serving = crate::game::integrated::tests::install_serving(game, false);
    game.next_entity = 6200;
    let mut player = PlayerMotion::new(game.motion, Vec3::new(3.0, 64.0, 5.0)).unwrap();
    player.entity_id = 7;
    game.player = Some(player);
    game.level.player_uuid = Some(horizon_client::lan::playerdata::uuid_ints(7));
    let at = Vec3::new(4.5, 64.0, 5.5);
    for (id, kind) in [(CHEST, CartKind::Chest), (HOPPER, CartKind::Hopper)] {
        let mut cart = Minecart::new(id, kind, at);
        cart.loot = Some(PendingContainerLoot {
            table: Tag::String(TABLE.into()),
            seed: Some(Tag::Long(37)),
        });
        game.carts.push(cart);
    }
    game.boats
        .push(Boat::new(BOAT, "oak".into(), at, 0.0).with_chest());
    game.persist.raw.insert(
        BOAT,
        Tag::compound([("LootTable", Tag::String(TABLE.into()))]),
    );
    let piglin = game.mobs.len();
    let kind = game
        .res
        .mob_types()
        .get("minecraft:piglin")
        .unwrap()
        .clone();
    game.mobs.push(horizon_client::mobs::Mob::new(
        6199,
        kind,
        Vec3::new(3.0, 64.0, 8.0),
        0.0,
    ));
    let level = game.level(game.dim.id()).unwrap();
    let fake = game.fake_player(level, 1234, "machine").unwrap();
    let fake_conn = game
        .lan
        .as_ref()
        .unwrap()
        .hub
        .guests
        .iter()
        .find(|g| g.is_fake())
        .unwrap()
        .conn;
    game.lan
        .as_mut()
        .unwrap()
        .hub
        .update_guest(fake_conn, |g| {
            g.position = [3.0, 64.0, 5.0];
        })
        .unwrap();
    let watch = Watch::default();
    let mods = vec![ModEntry::new("watch", Box::new(watch.clone()))].into();
    mod_platform::testing::with_mods(mods, || {
        // A fake has no window to receive the menu. In particular it cannot be
        // the first player to generate a cart's loot.
        let interact = mod_api::PlayerAction::InteractOn {
            hand: Hand::Main,
            target: game.entity(CHEST).unwrap(),
            location: [0.0, 0.4, 0.0],
        };
        assert_eq!(
            game.player_perform_action(fake, interact),
            Ok(mod_api::ActionOutcome::Consumed)
        );
        assert!(pending(game, CHEST));
        assert!(watch.0.lock().unwrap().sequence.is_empty());
        assert!(!game.world.block_entities.contains_key(&key(CHEST)));
        assert!(game.player_remove_fake(fake));

        for (id, menu) in [(CHEST, ROWS), (HOPPER, "minecraft:hopper"), (BOAT, ROWS)] {
            watch.decide(Decision::Allow);
            click(game, 12, id, true);
            assert!(watch.0.lock().unwrap().sequence.is_empty());
            assert!(pending(game, id));
            assert!(window(game, 12).is_none());
            for decision in [Decision::VetoFirst, Decision::VetoSecond] {
                watch.decide(decision);
                click(game, 12, id, false);
                if matches!(decision, Decision::VetoFirst) {
                    watch.expect(12, menu, &["first"]);
                } else {
                    watch.expect(12, menu, &["first", "second"]);
                }
                assert!(pending(game, id));
                assert!(window(game, 12).is_none());
                assert!(!game.world.block_entities.contains_key(&key(id)));
                assert_eq!(game.mobs[piglin].extra.anger, 0);
            }
            watch.decide(Decision::Allow);
            click(game, 12, id, false);
            let first = window(game, 12).unwrap();
            assert!(!pending(game, id));
            assert_eq!(count(game, key(id), "minecraft:diamond"), 1);
            assert_eq!(watch.0.lock().unwrap().rolls, [(Some(id), Some(12))]);
            if id == HOPPER {
                watch.expect(12, menu, &["first", "second", "loot", "menu"]);
                assert_eq!(game.mobs[piglin].extra.anger, 0);
            } else {
                watch.expect(12, menu, &["first", "second", "loot", "menu", "event"]);
                assert_eq!(game.mobs[piglin].extra.anger, 600);
            }
            let mob = &mut game.mobs[piglin];
            mob.extra.anger = 0;
            mob.ai.target = None;
            mob.extra.piglin.guarded_angry_at = None;
            mob.extra.piglin.angry_at = None;

            // The first viewer's unpublished edit is not this attempt's to
            // reset, copy back or remove. A spectator can inspect it now.
            let emerald = Some(ItemStack::new("minecraft:emerald", 2));
            game.world
                .block_entities
                .get_mut(&key(id))
                .unwrap()
                .slots_mut()[0] = emerald.clone();
            watch.decide(Decision::VetoSecond);
            click(game, 13, id, false);
            watch.expect(13, menu, &["first", "second"]);
            assert_eq!(window(game, 12), Some(first));
            assert!(window(game, 13).is_none());
            assert_eq!(
                game.world.block_entities.get(&key(id)).unwrap().slots()[0],
                emerald
            );
            watch.decide(Decision::Allow);
            click(game, 13, id, true);
            watch.expect(13, menu, &["first", "second", "menu"]);
            assert!(window(game, 13).is_some());
            assert_eq!(game.mobs[piglin].extra.anger, 0);
            game.guest_close_all(13);
            assert_eq!(
                game.world.block_entities.get(&key(id)).unwrap().slots()[0],
                emerald
            );
            game.guest_close_all(12);
            assert!(!game.world.block_entities.contains_key(&key(id)));
        }

        // The host and the riding key use the same gate, including when a
        // previous window must survive a veto.
        game.riding = Some(BOAT);
        game.persist.raw.insert(
            BOAT,
            Tag::compound([("LootTable", Tag::String(TABLE.into()))]),
        );
        watch.decide(Decision::VetoSecond);
        assert!(game.open_ridden_chest_boat());
        watch.expect(7, ROWS, &["first", "second"]);
        assert!(pending(game, BOAT));
        assert!(game.container.is_none());
        assert_eq!(game.mobs[piglin].extra.anger, 0);
        // The local screen has its own admission, after both menu hooks.
        // Screen hooks are heard only by the client role.
        let role = game.options.execution_role;
        game.options.execution_role = crate::game::execution_role::ExecutionRole::Client;
        game.screen = Screen::Playing;
        watch.decide(Decision::VetoScreen);
        assert!(game.open_ridden_chest_boat());
        assert_eq!(watch.0.lock().unwrap().sequence.last(), Some(&"veto"));
        assert!(pending(game, BOAT));
        assert!(game.screen == Screen::Playing);
        assert!(game.container.is_none());
        assert!(!game.world.block_entities.contains_key(&key(BOAT)));
        assert_eq!(game.mobs[piglin].extra.anger, 0);
        game.options.execution_role = role;

        watch.decide(Decision::Allow);
        assert!(game.open_ridden_chest_boat());
        watch.expect(7, ROWS, &["first", "second", "loot", "event"]);
        assert_eq!(watch.0.lock().unwrap().rolls, [(Some(BOAT), Some(7))]);
        assert_eq!(game.container, Some(key(BOAT)));
        assert!(game.screen == Screen::Inventory);
        watch.decide(Decision::VetoSecond);
        game.open_cart_container(0);
        watch.expect(7, ROWS, &["first", "second"]);
        assert_eq!(game.container, Some(key(BOAT)));
        assert!(!game.world.block_entities.contains_key(&key(CHEST)));
        game.close_container();
        game.riding = None;

        // A mod must not evict the requester's previous menu by vetoing
        // another vehicle, and the previous viewer keeps the edited slots.
        watch.decide(Decision::Allow);
        click(game, 12, HOPPER, false);
        let previous = window(game, 12).unwrap();
        watch.decide(Decision::VetoSecond);
        click(game, 12, CHEST, false);
        watch.expect(12, ROWS, &["first", "second"]);
        assert_eq!(window(game, 12), Some(previous));
        assert!(game.world.block_entities.contains_key(&key(HOPPER)));
        assert!(!game.world.block_entities.contains_key(&key(CHEST)));
        game.guest_close_all(12);

        // A discard is visible at the hook even before the resident list is swept.
        watch.decide(Decision::Discard(CHEST));
        click(game, 12, CHEST, false);
        watch.expect(12, ROWS, &["first", "second"]);
        assert!(window(game, 12).is_none());
        assert!(!game.world.block_entities.contains_key(&key(CHEST)));
    });
    station_during_loot(game);
}

/// An advancement reward opens a real crafting window outside Guest.menu.
/// The in-flight vehicle open must leave it as the guest's sole window.
fn station_during_loot(game: &mut Game<'_>) {
    struct Table;
    #[mod_api::__subscriptions]
    impl Hooks for Table {
        fn player_advancement_progress(
            &self,
            host: &mut dyn ServerHost,
            event: &mut mod_api::PlayerAdvancementProgressEvent<'_>,
        ) {
            if event.advancement == "test:vehicle" {
                let player = host.player(event.player).unwrap();
                let table = crate::game::native_stations_tests::menu_key("minecraft:crafting");
                let stick = mod_api::__private::item_key("minecraft:stick").unwrap();
                player
                    .open_station(host, table, vec![], vec![stick])
                    .unwrap()
                    .unwrap();
            }
        }
    }

    let files = [("advancement/test:vehicle".into(), vec![br#"{"criteria":{"loot":{"trigger":"minecraft:player_generates_container_loot","conditions":{"loot_tables":"test:first_access"}}}}"#.to_vec()])];
    game.adv.tree = Arc::new(horizon_client::advancements::Tree::load_with(
        &game.options.resources.join("data"),
        &super::PackOverlay {
            files: &files,
            ..super::PackOverlay::NONE
        },
    ));
    game.adv.loaded = true;
    game.persist.raw.insert(
        BOAT,
        Tag::compound([("LootTable", Tag::String(TABLE.into()))]),
    );
    game.lan
        .as_mut()
        .unwrap()
        .hub
        .update_guest(12, |g| {
            g.inventory[5] = Some(ItemStack::new("minecraft:stick", 1));
        })
        .unwrap();
    let mods = vec![ModEntry::new("table", Box::new(Table))].into();
    mod_platform::testing::with_mods(mods, || {
        click(game, 12, BOAT, false);
        assert!(!pending(game, BOAT));
        let windows = game.guest_open_windows(12);
        assert_eq!(windows.len(), 1);
        assert!(game.is_portable_station(12, windows[0]));
        assert!(!game.world.block_entities.contains_key(&key(BOAT)));
        game.guest_close_all(12);
    });
}

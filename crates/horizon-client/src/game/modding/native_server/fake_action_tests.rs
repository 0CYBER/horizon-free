use super::super::Game;
use super::super::native_entity_refs::tests::with_game;
use super::{Acting, ActionOutcome, ActionRefused, FakeEffect, PlayerAction};
use horizon_client::items::ItemStack;
use mod_api::PlayerActionSetup;
use mod_api::{BlockHit, Hand, PlayerRef};
use std::sync::Arc;

/// A server with a real guest (uuid 1) and a fake (uuid 2) standing at (0.5, 64, 0.5) on
/// a stone floor, holding `item`, in game mode `mode`: the fake's handle and both conns.
pub(in crate::game) fn fake(
    game: &mut Game<'_>,
    item: Option<&str>,
    mode: i32,
) -> (PlayerRef, u32, u32) {
    super::super::bossbars::audience_tests::add_real_and_fake(game);
    game.options.dedicated = Some(Vec::new());
    for (x, z) in (-1..=1).flat_map(|x| (-1..=1).map(move |z| (x, z))) {
        let mut chunk = horizon_client::chunk::Chunk::empty(x, z);
        chunk.lit = true;
        game.world.chunks.insert((x, z), Arc::new(chunk));
    }
    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap();
    for x in -3..=3 {
        for z in -3..=3 {
            game.world.set(x, 63, z, stone).unwrap();
        }
    }
    let level = game.level(game.dim.id()).unwrap();
    let player = game.fake_player(level, 2, "fake").unwrap();
    let host = game.lan.as_mut().unwrap();
    let conn = |uuid| {
        host.hub
            .guests
            .iter()
            .find(|g| g.uuid == uuid)
            .unwrap()
            .conn
    };
    let (fake, real) = (conn(2), conn(1));
    host.hub.guests.update_all(|g| {
        g.position = [0.5, 64.0, 0.5];
        g.game_mode = mode;
        g.abilities.update_for_mode(mode);
        g.inventory[g.selected] = item.map(|i| ItemStack::new(i, 1));
    });
    (player, fake, real)
}

fn place(game: &mut Game<'_>, pos: [i32; 3], state: &str) {
    // `name[key=value,...]`, as a command writes a state.
    let (name, props) = state.split_once('[').unwrap_or((state, "]"));
    let properties = props
        .trim_end_matches(']')
        .split(',')
        .filter_map(|kv| kv.split_once('='))
        .map(|(k, v)| (k.into(), v.into()))
        .collect();
    let state = horizon_world::chunk::BlockState {
        name: name.into(),
        properties,
    };
    let id = game.pack.assets.registry.resolve(&state).unwrap();
    game.world.set(pos[0], pos[1], pos[2], id).unwrap();
}

/// A click on the top of the block at `pos`.
fn on_top(pos: [i32; 3]) -> PlayerAction {
    let [x, y, z] = pos.map(f64::from);
    PlayerAction::UseOn {
        hand: Hand::Main,
        pos,
        hit: BlockHit::new([x + 0.5, y + 1.0, z + 0.5], [0, 1, 0], false),
    }
}

use super::super::{
    boats::Boat, minecarts::CART_KEY_Y, minecarts::CartKind, minecarts::Minecart,
    respawn_anchor::RespawnConfig, stations::Kind, stations::Station,
};

fn held(game: &Game<'_>, uuid: u128) -> Option<ItemStack> {
    let host = game.lan.as_ref().unwrap();
    let g = host.hub.guests.iter().find(|g| g.uuid == uuid).unwrap();
    g.inventory[g.selected].clone()
}

/// A wandering trader at `at`, entity id `id`, and its handle.
fn trader(game: &mut Game<'_>, id: u32, at: [f64; 3]) -> mod_api::EntityRef {
    let kind = game
        .res
        .mob_types()
        .get("minecraft:wandering_trader")
        .unwrap()
        .clone();
    let [x, y, z] = at;
    game.mobs.push(horizon_client::mobs::Mob::new(
        id,
        kind,
        horizon_core::geometry::Vec3::new(x, y, z),
        0.0,
    ));
    mod_api::EntityRef::new(game.native_lifecycle.epoch().unwrap(), id)
}

/// A fake player's use on a trader frees it again: the session the use
/// opened closes through the merchant's own close path, so the trader is
/// not left trading and the next use opens it as the first did.
#[test]
#[ignore = "daily"]
fn a_trader_a_fake_player_used_trades_with_the_next_one() {
    with_game(|game| {
        let (player, ..) = fake(game, Some("minecraft:stick"), 0);
        let id = 6000;
        let target = trader(game, id, [2.5, 64.0, 0.5]);
        let interact = PlayerAction::InteractOn {
            hand: Hand::Main,
            target,
            location: [0.0, 0.5, 0.0],
        };
        assert_eq!(
            game.player_perform_action(player, interact),
            Ok(ActionOutcome::Consumed)
        );
        let mob = game.mobs.iter().find(|m| m.id == id).unwrap();
        // With no offers the menu never opens, and this test would say nothing.
        let offers = mob.extra.trade.as_ref().map_or(0, |t| t.offers.len());
        assert!(offers > 0, "a wandering trader has offers");
        assert!(!mob.extra.flag2, "the trader is not left trading");
        assert!(game.station.is_none(), "the session is not left open");
        assert_eq!(
            game.player_perform_action(player, interact),
            Ok(ActionOutcome::Consumed),
            "the next use opens it again",
        );
    });
}

/// A chest minecart, a hopper minecart and a chest boat: the items stay
/// on the vehicle, and the menu's stand-in is out of the level, where a
/// transfer would edit it instead of the vehicle.
#[test]
#[ignore = "daily"]
fn a_vehicles_chest_a_fake_player_used_keeps_its_items_and_no_stand_in() {
    with_game(|game| {
        let (player, fake_conn, _) = fake(game, None, 0);
        let at = horizon_core::geometry::Vec3::new(2.5, 64.0, 0.5);
        let diamonds = Some(ItemStack::new("minecraft:diamond", 5));
        let mut vehicles = Vec::new();
        for (id, kind) in [(6100, CartKind::Chest), (6101, CartKind::Hopper)] {
            let mut cart = Minecart::new(id, kind, at);
            cart.items[3] = diamonds.clone();
            vehicles.push((id, false));
            game.carts.push(cart);
        }
        let mut boat = Boat::new(6102, "oak".into(), at, 0.0).with_chest();
        boat.items[3] = diamonds.clone();
        // ChestBoat.interact opens the chest for a sneaking player.
        vehicles.push((6102, true));
        game.boats.push(boat);

        for (id, sneaking) in vehicles {
            let target = mod_api::EntityRef::new(game.native_lifecycle.epoch().unwrap(), id);
            let interact = PlayerAction::InteractOn {
                hand: Hand::Main,
                target,
                location: [0.0, 0.5, 0.0],
            };
            // Twice: the second use is the next one finding it as it was.
            for _ in 0..2 {
                game.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(fake_conn, |guest| guest.sneaking = sneaking)
                    .unwrap();
                assert_eq!(
                    game.player_perform_action(player, interact),
                    Ok(ActionOutcome::Consumed)
                );
                let key = (i32::MAX - 15, CART_KEY_Y, id as i32);
                assert!(
                    game.world.block_entities.get(&key).is_none(),
                    "vehicle {id} left a stand-in",
                );
                assert!(game.container.is_none());
                let items = game
                    .carts
                    .iter()
                    .find(|c| c.id == id)
                    .map(|c| &c.items)
                    .or_else(|| game.boats.iter().find(|b| b.id == id).map(|b| &b.items))
                    .unwrap();
                assert_eq!(items[3], diamonds, "vehicle {id} lost its items");
            }
        }
    });
}

/// A real guest keeps its vehicle menu over a cart a fake player then
/// uses: the refused open closes only a stand-in nobody is looking at,
/// and the staging does not reset what the viewer's menu is editing.
#[test]
#[ignore = "daily"]
fn a_viewer_keeps_the_vehicle_menu_a_fake_player_used() {
    use horizon_client::containers::BlockEntity;
    use horizon_client::lan::menu::Slots;
    with_game(|game| {
        let (player, fake_conn, real_conn) = fake(game, None, 0);
        let at = horizon_core::geometry::Vec3::new(2.5, 64.0, 0.5);
        let mut cart = Minecart::new(6110, CartKind::Chest, at);
        cart.items[3] = Some(ItemStack::new("minecraft:diamond", 5));
        game.carts.push(cart);
        let gi = game
            .lan
            .as_ref()
            .unwrap()
            .hub
            .guests
            .iter()
            .position(|g| g.conn == real_conn)
            .unwrap();
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(real_conn, |guest| guest.position = [0.5, 64.0, 0.5])
            .unwrap();
        assert_eq!(
            game.guest_interact(real_conn, gi, 6110, Hand::Main, [2.5, 64.5, 0.5]),
            Ok(true),
            "the guest's use opens the vehicle's menu",
        );
        let key = (i32::MAX - 15, CART_KEY_Y, 6110);
        let viewer = |game: &Game<'_>| {
            game.lan
                .as_ref()
                .unwrap()
                .hub
                .guest(real_conn)
                .unwrap()
                .menu
                .as_ref()
                .is_some_and(|m| m.slots == Slots::Block(key))
        };
        assert!(viewer(game), "the guest's use opened the vehicle's menu");
        assert!(game.world.block_entities.contains_key(&key));
        // The viewer's live edit: its menu's clicks write through to the
        // stand-in (`source.write` after every click).
        let emerald = Some(ItemStack::new("minecraft:emerald", 2));
        if let Some(horizon_client::containers::BlockEntity::Chest(items)) =
            game.world.block_entities.get_mut(&key)
        {
            items[4] = emerald.clone();
        }
        let target = mod_api::EntityRef::new(game.native_lifecycle.epoch().unwrap(), 6110);
        assert_eq!(
            game.player_perform_action(
                player,
                PlayerAction::InteractOn {
                    hand: Hand::Main,
                    target,
                    location: [0.0, 0.5, 0.0],
                },
            ),
            Ok(ActionOutcome::Consumed)
        );
        assert!(viewer(game), "the fake's use kept the viewer's menu");
        assert!(
            game.world.block_entities.contains_key(&key),
            "the fake's use kept the stand-in the menu backs",
        );
        let BlockEntity::Chest(items) = &game.world.block_entities[&key] else {
            unreachable!()
        };
        assert_eq!(items[3], Some(ItemStack::new("minecraft:diamond", 5)));
        assert_eq!(items[4], emerald, "the staging kept the viewer's edit");
        game.guest_close_all(real_conn);
        assert!(!game.world.block_entities.contains_key(&key));
        let items = &game.carts.iter().find(|c| c.id == 6110).unwrap().items;
        assert_eq!(
            items[3],
            Some(ItemStack::new("minecraft:diamond", 5)),
            "the viewer's close put the items back",
        );
        assert_eq!(items[4], emerald, "the viewer's edit reached the vehicle");
        assert!(
            game.lan
                .as_ref()
                .unwrap()
                .hub
                .guest(fake_conn)
                .unwrap()
                .menu
                .is_none()
        );
    });
}

/// A fake player's click on a shulker box or an ender chest is refused
/// at the open: no open count climbs, no stand-in chest enters the level
/// and no lid opens.
#[test]
#[ignore = "daily"]
fn a_shulker_box_and_an_ender_chest_a_fake_player_used_are_left_shut() {
    with_game(|game| {
        let (player, ..) = fake(game, None, 0);
        let shulker = [1, 64, 0];
        place(game, shulker, "minecraft:shulker_box");
        let count = |game: &Game<'_>| game.be_anims.shulkers.get(&shulker).map(|s| s.open_count);
        assert_eq!(
            game.player_perform_action(player, on_top(shulker)),
            Ok(ActionOutcome::EffectBlocked(FakeEffect::Menu))
        );
        assert!(
            count(game).is_none_or(|c| c == 0),
            "the use is refused at the open, nothing opened"
        );
        assert!(game.container.is_none());
        assert_eq!(
            game.player_perform_action(player, on_top(shulker)),
            Ok(ActionOutcome::EffectBlocked(FakeEffect::Menu)),
            "the next use is refused the same way",
        );
        assert!(
            count(game).is_none_or(|c| c == 0),
            "the count doesn't climb"
        );

        let diamonds = Some(ItemStack::new("minecraft:diamond", 5));
        game.ender_items[0] = diamonds.clone();
        let ender = [2, 64, 0];
        place(game, ender, "minecraft:ender_chest");
        let key = (ender[0], ender[1], ender[2]);
        // A raw block state has no stand-in. Establish the closed state
        // whose preservation this refused action is meant to check.
        game.open_ender_chest(key);
        game.close_ender_chest();
        game.container = None;
        assert_eq!(
            game.player_perform_action(player, on_top(ender)),
            Ok(ActionOutcome::EffectBlocked(FakeEffect::Menu))
        );
        assert!(game.ender_open.is_none());
        match game.world.block_entities.get(&key) {
            Some(horizon_client::chunk::block_entity::BlockEntity::Chest(items)) => assert!(
                items.iter().all(Option::is_none),
                "the player's items stayed"
            ),
            other => panic!("the ender chest lost its block entity: {other:?}"),
        }
        assert_eq!(
            game.ender_items[0], diamonds,
            "the server's own ender items changed"
        );
        assert!(
            !game.block_activity.lid_openers.contains_key(&key),
            "its lid stayed open"
        );
    });
}

/// Each field holds a value the use can't have written, so a swap that
/// forgets one fails whether the use changed it or not.
#[test]
#[ignore = "daily"]
fn the_servers_own_player_state_comes_back_after_a_fake_use() {
    with_game(|game| {
        let (player, ..) = fake(game, None, 0);
        let dim = game.dim;
        let config = RespawnConfig {
            dim,
            pos: [1, 2, 3],
            yaw: 0.0,
            pitch: 0.0,
            forced: false,
        };
        let spawn = horizon_core::geometry::Vec3::new(1.0, 2.0, 3.0);
        game.station = Some(Station::new_kind(Kind::Anvil, [4, 5, 6]));
        game.craft_table = Some([7, 8, 9]);
        game.experience.level = 7;
        game.respawn_config = Some(config);
        game.spawn = Some(spawn);
        // An ender inventory left open goes back while the fake player
        // acts, and its stand-in returns afterwards, as a guest's turn does.
        let stand_in = (12, 64, 8);
        game.open_ender_chest(stand_in);
        game.container = None;

        place(game, [1, 64, 0], "minecraft:crafting_table");
        assert_eq!(
            game.player_perform_action(player, on_top([1, 64, 0])),
            Ok(ActionOutcome::EffectBlocked(FakeEffect::Menu))
        );
        assert_eq!(
            game.station.as_ref().map(|s| (s.kind, s.pos)),
            Some((Kind::Anvil, [4, 5, 6])),
        );
        assert_eq!(game.craft_table, Some([7, 8, 9]));
        assert_eq!(game.experience.level, 7);
        assert_eq!(game.respawn_config, Some(config));
        assert_eq!(game.spawn, Some(spawn));
        assert_eq!(game.ender_open.map(|(k, _)| k), Some(stand_in));
        assert!(game.world.block_entities.get(&stand_in).is_some());

        let setup = PlayerActionSetup::new(
            Some(crate::game::api_values::test_snapshot(&ItemStack::new(
                "minecraft:fishing_rod",
                1,
            ))),
            [0.5, 64.0 + f64::from(1.62_f32), 0.5],
            0.0,
            0.0,
            false,
        );
        let rod = player
            .perform_action_scoped(game, PlayerAction::UseItem { hand: Hand::Main }, setup)
            .unwrap();
        assert_eq!(rod.outcome, ActionOutcome::Consumed, "the rod casts");
        assert!(game.hook.is_none(), "no hook is left for nobody to reel in");
    });
}

#[test]
#[ignore = "daily"]
fn scoped_fake_player_attack_starts_fully_charged() {
    with_game(|game| {
        let (player, ..) = fake(game, None, 0);
        let kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
        game.mobs.push(horizon_client::mobs::Mob::new(
            5001,
            kind,
            horizon_core::geometry::Vec3::new(2.0, 64.0, 0.5),
            0.0,
        ));
        let target = game.entity(5001).unwrap();
        let setup = PlayerActionSetup::new(
            Some(crate::game::api_values::test_snapshot(&ItemStack::new(
                "minecraft:diamond_sword",
                1,
            ))),
            [0.5, 64.0 + f64::from(1.62_f32), 0.5],
            -90.0,
            0.0,
            false,
        );
        let result = player
            .perform_action_scoped(game, PlayerAction::Attack { target }, setup)
            .unwrap();
        assert_eq!(result.outcome, ActionOutcome::Consumed);
        let cow = game.mobs.iter().find(|m| m.id == 5001).unwrap();
        // A fully charged diamond sword deals 7.0 damage to a 10.0-HP cow (leaving 3.0);
        // an uncharged attack at attack_ticks == 0 would deal only a small fraction.
        assert!(
            (cow.health - 3.0).abs() < 0.01,
            "expected full-charge diamond sword hit leaving 3.0 HP, got {}",
            cow.health
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_fake_uses_items_through_the_players_own_path() {
    // A log on stone: placed, one used up.
    with_game(|game| {
        let (player, ..) = fake(game, Some("minecraft:oak_log"), 0);
        assert_eq!(
            game.player_perform_action(player, on_top([1, 63, 0])),
            Ok(ActionOutcome::Consumed)
        );
        let level = game.level(game.dim.id()).unwrap();
        let log = game.level_block_property(level, [1, 64, 0], "axis");
        assert_eq!(log.as_deref(), Some("y"), "placed on a top face, standing");
        assert_eq!(held(game, 2), None);
    });
    // A bucket clicked on a block passes, as vanilla's does (BucketItem has no useOn), and
    // empties when used, by its ray from the eyes (looking straight down here).
    with_game(|game| {
        let (player, ..) = fake(game, Some("minecraft:water_bucket"), 0);
        game.lan.as_mut().unwrap().hub.guests.update_all(|g| {
            g.pitch = 90.0;
        });
        assert_eq!(
            game.player_perform_action(player, on_top([1, 63, 0])),
            Ok(ActionOutcome::Passed)
        );
        let water = PlayerAction::UseItem { hand: Hand::Main };
        assert_eq!(
            game.player_perform_action(player, water),
            Ok(ActionOutcome::Consumed)
        );
        let level = game.level(game.dim.id()).unwrap();
        assert_eq!(
            game.level_block(level, [0, 64, 0])
                .and_then(mod_api::__private::block_key_id),
            Some("minecraft:water")
        );
        assert_eq!(
            held(game, 2).map(|s| s.item.to_string()).as_deref(),
            Some("minecraft:bucket")
        );
    });
    // A pearl thrown into the air: one used up.
    with_game(|game| {
        let (player, ..) = fake(game, Some("minecraft:ender_pearl"), 0);
        let pearl = PlayerAction::UseItem { hand: Hand::Main };
        assert_eq!(
            game.player_perform_action(player, pearl),
            Ok(ActionOutcome::Consumed)
        );
        assert_eq!(held(game, 2), None);
    });
}

/// A zombie standing at `at`, entity id `id`, and its handle.
fn zombie(game: &mut Game<'_>, id: u32, at: [f64; 3]) -> mod_api::EntityRef {
    let kind = game
        .res
        .mob_types()
        .get("minecraft:zombie")
        .unwrap()
        .clone();
    let [x, y, z] = at;
    game.mobs.push(horizon_client::mobs::Mob::new(
        id,
        kind,
        horizon_core::geometry::Vec3::new(x, y, z),
        0.0,
    ));
    mod_api::EntityRef::new(game.native_lifecycle.epoch().unwrap(), id)
}

fn health(game: &Game<'_>, id: u32) -> f32 {
    game.mobs.iter().find(|m| m.id == id).unwrap().health
}

#[test]
#[ignore = "daily"]
fn scoped_fake_use_returns_items_and_restores_persistent_state() {
    with_game(|game| {
        let (player, conn, _) = fake(game, Some("minecraft:diamond"), 1);
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(conn, |guest| {
                guest.yaw = 31.0;
                guest.pitch = 12.0;
                guest.selected = 3;
                guest.inventory[3] = Some(ItemStack::new("minecraft:emerald", 4));
                guest.offhand = Some(ItemStack::new("minecraft:apple", 2));
                guest.sneaking = true;
                guest.previous_game_mode = Some(3);
                guest.motion.as_mut().unwrap().shift_key_down = true;
            })
            .unwrap();
        game.lan
            .as_mut()
            .unwrap()
            .play
            .get_mut(&conn)
            .unwrap()
            .cooldowns
            .add("minecraft:bucket".into(), 100);
        let kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
        game.mobs.push(horizon_client::mobs::Mob::new(
            5000,
            kind,
            horizon_core::geometry::Vec3::new(2.0, 64.0, 0.5),
            0.0,
        ));
        let target = game.entity(5000).unwrap();
        let setup = PlayerActionSetup::new(
            Some(crate::game::api_values::test_snapshot(&ItemStack::new(
                "minecraft:bucket",
                2,
            ))),
            [0.5, 64.0 + f64::from(1.62_f32), 0.5],
            170.0,
            -15.0,
            false,
        );
        let action = PlayerAction::InteractOn {
            hand: Hand::Main,
            target,
            location: [0.0, 0.5, 0.0],
        };
        let result = player.perform_action_scoped(game, action, setup).unwrap();
        assert_eq!(result.outcome, ActionOutcome::Consumed);
        assert_eq!(
            result.held,
            Some(crate::game::api_values::test_snapshot(&ItemStack::new(
                "minecraft:bucket",
                1
            )))
        );
        assert_eq!(
            result.other,
            vec![crate::game::api_values::test_snapshot(&ItemStack::new(
                "minecraft:milk_bucket",
                1
            ))]
        );
        let guest = game.lan.as_ref().unwrap().hub.guest(conn).unwrap();
        assert_eq!(guest.position, [0.5, 64.0, 0.5]);
        assert_eq!(
            (guest.yaw, guest.pitch, guest.selected, guest.game_mode),
            (31.0, 12.0, 3, 1)
        );
        assert_eq!(guest.previous_game_mode, Some(3));
        assert_eq!(guest.offhand, Some(ItemStack::new("minecraft:apple", 2)));
        assert_eq!(
            guest.inventory[3],
            Some(ItemStack::new("minecraft:emerald", 4))
        );
        assert!(guest.sneaking && guest.motion.as_ref().unwrap().shift_key_down);
        let level = game.level(game.dim.id()).unwrap();
        assert_eq!(game.fake_player(level, 2, "fake"), Some(player));
        // The original cooldown is still in force, not the temporary action's timer.
        assert!(
            game.lan.as_ref().unwrap().play[&conn]
                .cooldowns
                .is_on_cooldown("minecraft:bucket")
        );
        assert_eq!(game.lan.as_ref().unwrap().hub.guests.len(), 2);
    });
}

#[test]
#[ignore = "daily"]
fn scoped_fake_use_restores_the_persistent_menu_owner() {
    with_game(|game| {
        let (player, conn, _) = fake(game, Some("minecraft:diamond"), 1);
        let mut menu = Box::new(horizon_client::menu::Menu::new(
            horizon_client::menu::Kind::Inventory,
        ));
        menu.carried = Some(ItemStack::new("minecraft:stick", 3));
        let owner = (&*menu) as *const horizon_client::menu::Menu;
        *game
            .lan
            .as_mut()
            .unwrap()
            .menus
            .entry(conn)
            .or_default()
            .crafting
            .inventory = Some(menu);
        place(game, [1, 64, 0], "minecraft:chest");
        let setup = PlayerActionSetup::new(
            Some(crate::game::api_values::test_snapshot(&ItemStack::new(
                "minecraft:oak_log",
                1,
            ))),
            [0.5, 64.0 + f64::from(1.62_f32), 0.5],
            0.0,
            90.0,
            false,
        );
        let result = game
            .player_perform_action_scoped(player, on_top([1, 64, 0]), setup)
            .unwrap();
        assert_eq!(
            result.outcome,
            ActionOutcome::EffectBlocked(FakeEffect::Menu)
        );
        let restored = game.lan.as_ref().unwrap().menus[&conn]
            .crafting
            .inventory
            .as_ref()
            .unwrap();
        assert_eq!((&**restored) as *const horizon_client::menu::Menu, owner);
        assert_eq!(restored.carried, Some(ItemStack::new("minecraft:stick", 3)));
    });
}

#[test]
#[ignore = "daily"]
fn scoped_fake_use_uses_viewpoint_secondary_use_and_restores_on_refusal() {
    with_game(|game| {
        let (player, conn, _) = fake(game, Some("minecraft:diamond"), 1);
        let setup = |item, sneaking| {
            PlayerActionSetup::new(
                Some(crate::game::api_values::test_snapshot(&ItemStack::new(
                    item, 1,
                ))),
                [0.5, 64.0 + f64::from(1.62_f32), 0.5],
                0.0,
                90.0,
                sneaking,
            )
        };
        // Air use rays from the supplied eyes/look, not the persistent fake's view.
        let mut viewpoint = setup("minecraft:water_bucket", false);
        viewpoint.eye = [2.5, 64.0 + f64::from(1.62_f32), 2.5];
        viewpoint.yaw = 117.0;
        let result = game
            .player_perform_action_scoped(
                player,
                PlayerAction::UseItem { hand: Hand::Main },
                viewpoint,
            )
            .unwrap();
        assert_eq!(result.outcome, ActionOutcome::Consumed);
        assert_eq!(
            result.held,
            Some(crate::game::api_values::test_snapshot(&ItemStack::new(
                "minecraft:bucket",
                1
            )))
        );
        let level = game.level(game.dim.id()).unwrap();
        assert_eq!(
            game.level_block(level, [2, 64, 2])
                .and_then(mod_api::__private::block_key_id),
            Some("minecraft:water")
        );
        place(game, [1, 64, 0], "minecraft:chest");
        let result = game
            .player_perform_action_scoped(
                player,
                on_top([1, 64, 0]),
                setup("minecraft:oak_log", false),
            )
            .unwrap();
        assert_eq!(
            result.outcome,
            ActionOutcome::EffectBlocked(FakeEffect::Menu)
        );
        let result = game
            .player_perform_action_scoped(
                player,
                on_top([1, 64, 0]),
                setup("minecraft:oak_log", true),
            )
            .unwrap();
        assert_eq!(result.outcome, ActionOutcome::Consumed);
        assert_eq!(
            result.held, None,
            "survival placement consumes the temporary stack"
        );
        assert_eq!(
            game.level_block(level, [1, 65, 0])
                .and_then(mod_api::__private::block_key_id),
            Some("minecraft:oak_log")
        );
        assert_eq!(
            game.player_perform_action_scoped(
                player,
                on_top([40, 63, 0]),
                setup("minecraft:oak_log", false)
            ),
            Err(ActionRefused::OutOfReach)
        );
        let mut invalid = setup("minecraft:oak_log", false);
        invalid.eye[0] = f64::NAN;
        assert_eq!(
            game.player_perform_action_scoped(player, on_top([1, 63, 0]), invalid),
            Err(ActionRefused::InvalidSetup)
        );
        let real = game.player(1).unwrap();
        assert_eq!(
            game.player_perform_action_scoped(
                real,
                on_top([1, 63, 0]),
                setup("minecraft:oak_log", false)
            ),
            Err(ActionRefused::NotFake)
        );
        let acting = Acting::start(&game.fake_action);
        assert_eq!(
            game.player_perform_action_scoped(
                player,
                on_top([1, 63, 0]),
                setup("minecraft:oak_log", false)
            ),
            Err(ActionRefused::Busy)
        );
        drop(acting);
        assert_eq!(held(game, 2), Some(ItemStack::new("minecraft:diamond", 1)));
        let guest = game.lan.as_ref().unwrap().hub.guest(conn).unwrap();
        assert_eq!(guest.game_mode, 1);
        assert_eq!(guest.position, [0.5, 64.0, 0.5]);
    });
}

#[test]
#[ignore = "daily"]
fn fake_entity_interaction_checks_targets_and_does_not_use_items_in_air() {
    with_game(|game| {
        let (player, ..) = fake(game, Some("minecraft:ender_pearl"), 0);
        let near = zombie(game, 5000, [2.0, 64.0, 0.5]);
        let far = zombie(game, 5001, [20.0, 64.0, 0.5]);
        let interact = |target| PlayerAction::InteractOn {
            hand: Hand::Main,
            target,
            location: [0.0; 3],
        };
        assert_eq!(
            game.player_perform_action(player, interact(near)),
            Ok(ActionOutcome::Passed)
        );
        assert_eq!(
            held(game, 2),
            Some(ItemStack::new("minecraft:ender_pearl", 1))
        );
        assert!(game.creatures.projectiles.is_empty());
        assert_eq!(
            game.player_perform_action(player, interact(far)),
            Err(ActionRefused::OutOfReach)
        );
        assert_eq!(
            game.player_perform_action(player, interact(player.entity())),
            Err(ActionRefused::InvalidTarget)
        );
        let stale = mod_api::EntityRef::new(mod_api::WorldEpoch::new(0), near.id());
        assert_eq!(
            game.player_perform_action(player, interact(stale)),
            Err(ActionRefused::InvalidTarget)
        );
    });
}

/// A hook that panics inside a scoped action leaves the fake on its own body: its
/// inventory, menus and play state are back once the panic has passed.
#[test]
#[ignore = "daily"]
fn a_panic_inside_a_scoped_action_puts_the_fake_back() {
    use mod_api::{Flow, Hooks, HostSide, RightClickBlockEvent};
    #[derive(Default)]
    struct Boom;
    #[mod_api::horizon_mod]
    impl Hooks for Boom {
        fn right_click_block(&self, _: HostSide, _: &mut RightClickBlockEvent) -> Flow {
            panic!("a mod's hook fails mid-action");
        }
    }
    mod_platform::testing::with_mods(
        vec![mod_api::ModEntry::new("boom", Box::new(Boom))].into(),
        || {
            with_game(|game| {
                let (player, conn, _) = fake(game, Some("minecraft:diamond"), 0);
                let setup = PlayerActionSetup::new(
                    Some(crate::game::api_values::test_snapshot(&ItemStack::new(
                        "minecraft:oak_log",
                        1,
                    ))),
                    [0.5, 64.0 + f64::from(1.62_f32), 0.5],
                    0.0,
                    0.0,
                    false,
                );
                let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    game.player_perform_action_scoped(player, on_top([1, 63, 0]), setup)
                }));
                assert!(panicked.is_err(), "the hook's panic goes on");
                assert_eq!(held(game, 2), Some(ItemStack::new("minecraft:diamond", 1)));
                let guest = game.lan.as_ref().unwrap().hub.guest(conn).unwrap();
                assert_eq!(guest.position, [0.5, 64.0, 0.5]);
                assert!(game.lan.as_ref().unwrap().play.contains_key(&conn));
                assert!(!game.fake_action.acting());
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn scoped_fake_use_hooks_see_the_setup_and_fail_is_not_consumed() {
    use mod_api::{Flow, Hooks, HostSide, RightClickBlockEvent};
    use std::sync::atomic::{AtomicBool, Ordering};
    #[derive(Default)]
    struct Deny(Arc<AtomicBool>);
    #[mod_api::horizon_mod]
    impl Hooks for Deny {
        fn right_click_block(&self, host: HostSide, event: &mut RightClickBlockEvent) -> Flow {
            let HostSide::Server(host) = host else {
                panic!("server action");
            };
            assert_eq!(event.click.player, 2);
            let entity = host.entity(event.click.player_entity_id as u32).unwrap();
            assert_eq!(entity.rotation(host), Some([123.0, 17.0]));
            assert_eq!(
                entity.eye_position(host),
                Some([0.5, 64.0 + f64::from(1.62_f32), 0.5])
            );
            assert_eq!(entity.is_shift_key_down(host), Some(true));
            self.0.store(true, Ordering::Relaxed);
            *event.cancellation_result = mod_api::InteractionResult::Fail;
            Flow::Cancel
        }
    }
    let heard = Arc::new(AtomicBool::new(false));
    mod_platform::testing::with_mods(
        vec![mod_api::ModEntry::new(
            "deny",
            Box::new(Deny(heard.clone())),
        )]
        .into(),
        || {
            with_game(|game| {
                let (player, ..) = fake(game, Some("minecraft:diamond"), 0);
                game.use_failed = true;
                let result = player
                    .perform_action_scoped(
                        game,
                        on_top([1, 63, 0]),
                        PlayerActionSetup::new(
                            Some(crate::game::api_values::test_snapshot(&ItemStack::new(
                                "minecraft:oak_log",
                                1,
                            ))),
                            [0.5, 64.0 + f64::from(1.62_f32), 0.5],
                            123.0,
                            17.0,
                            true,
                        ),
                    )
                    .unwrap();
                assert!(
                    heard.load(Ordering::Relaxed),
                    "normal Host-bearing hook ran"
                );
                assert_eq!(result.outcome, ActionOutcome::Passed);
                assert_eq!(
                    result.held,
                    Some(crate::game::api_values::test_snapshot(&ItemStack::new(
                        "minecraft:oak_log",
                        1
                    )))
                );
                assert!(game.use_failed, "outer per-action flag restored");
                let level = game.level(game.dim.id()).unwrap();
                assert_eq!(
                    game.level_block(level, [1, 64, 0])
                        .and_then(mod_api::__private::block_key_id),
                    Some("minecraft:air")
                );
                assert_eq!(held(game, 2), Some(ItemStack::new("minecraft:diamond", 1)));
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn mob_target_setters_refuse_persistent_and_acting_fakes() {
    with_game(|game| {
        let (player, conn, _) = fake(game, None, 0);
        let entity = zombie(game, 5000, [2.0, 64.0, 0.5]);
        let mob = game.mob(entity).unwrap();
        let target = game.living(player.entity()).unwrap();
        assert!(!mob.set_target(game, Some(target)));
        assert_eq!(mob.target(game), None);
        assert_eq!(
            game.as_guest(conn, |g| mob.set_target(g, Some(target))),
            Some(false)
        );
        assert_eq!(mob.target(game), None);
        assert!(!game.lan.as_ref().unwrap().mob_players.contains_key(&5000));
    });
}

include!("fake_attack_and_effect_tests.rs");

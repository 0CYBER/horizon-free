//! `Item.use` reads the stack, not its item: a server that gives a potion a `food`, takes its
//! `consumable` away or puts it in a cooldown group decides what a right click does here.
use super::tests::{connect_menu_test, spawn_menu_test};
use crate::game::{Game, Hit, native_entity_refs::tests::with_game, shield::OFFHAND_SLOT};
use horizon_client::{chunk::Chunk, first_person::Hand, items::ItemStack, motion::PlayerMotion};
use horizon_protocol::{
    buf::{Codec, Reader, Writer},
    item::{Slot, component},
    packets::play::{Clientbound as C, Cooldown, EntityEvent, SetHealth, SetPlayerInventory},
};
use std::sync::Arc;

/// `FoodProperties`: no nutrition, no saturation, `canAlwaysEat` last.
const FOOD: &[u8] = &[0, 0, 0, 0, 0, 0];
const FOOD_WHEN_FULL: &[u8] = &[0, 0, 0, 0, 0, 1];
/// The same with nutrition 4 and saturation 1.
const MEAL: &[u8] = &[4, 0x3F, 0x80, 0, 0, 0];
/// `BlocksAttacks`' defaults: no delay, cooldown scale 1, no reductions, item damage (1, 0, 1),
/// and nothing bypasses it, no sounds.
const BLOCKS_ATTACKS: &[u8] = &[
    0, 0, 0, 0, 0x3F, 0x80, 0, 0, 0, 0x3F, 0x80, 0, 0, 0, 0, 0, 0, 0x3F, 0x80, 0, 0, 0, 0, 0,
];
/// `Consumable`: its seconds (0 and 1.5), the drink animation, no sound, no particles, no effects.
const DRUNK_AT_ONCE: &[u8] = &[0, 0, 0, 0, 2, 0, 0, 0];
const CONSUMED: &[u8] = &[0x3F, 0xC0, 0, 0, 2, 0, 0, 0];
/// `UseCooldown`: 5 seconds in the group `test:dash`.
const DASH: &[u8] = b"\x40\xA0\0\0\x01\x09test:dash";

/// Puts one `item` as the server sends it into the main hand, its component patch adding `added`
/// and taking `removed` away.
fn hold(game: &mut Game<'_>, item: &str, added: &[(i32, &[u8])], removed: &[i32]) {
    let mut w = Writer::new();
    let counts = [added.len() as i32, removed.len() as i32];
    for value in [1, game.item_id(item)].into_iter().chain(counts) {
        w.varint(value);
    }
    for (kind, value) in added {
        w.varint(*kind);
        w.bytes(value);
    }
    for kind in removed {
        w.varint(*kind);
    }
    let mut r = Reader::new(&w.data);
    let item = Slot::read(&mut r).unwrap();
    assert_eq!(r.remaining(), 0);
    game.handle_packet(C::SetPlayerInventory(SetPlayerInventory { slot: 0, item }))
        .unwrap();
}

/// Right clicks with that item: whether the hand drops and comes up again
/// (`LocalPlayer.itemUsed`, after a use that succeeded), and the slot in use after it.
fn right_click(
    game: &mut Game<'_>,
    item: &str,
    added: &[(i32, &[u8])],
    removed: &[i32],
) -> (bool, Option<usize>) {
    hold(game, item, added, removed);
    game.using = None;
    game.heights.main = 1.0;
    if !game.remote_use_block(Hand::Main) {
        game.remote_use_hands(mod_api::InteractionAttempt::Press);
    }
    (game.heights.main < 1.0, game.using.map(|(slot, _)| slot))
}

#[test]
#[ignore = "daily"]
fn a_right_click_follows_the_parts_the_server_gave_the_item() {
    with_game(|game| {
        let _connection = connect_menu_test(game);
        spawn_menu_test(game);
        game.selected = 0;
        let at = horizon_core::geometry::Vec3::new(0.5, 64.0, 3.5);
        game.player = Some(PlayerMotion::new(game.motion, at).unwrap());
        let hunger = |game: &mut Game<'_>, food: i32| {
            game.handle_packet(C::SetHealth(SetHealth {
                health: 20.0,
                food,
                saturation: 0.0,
            }))
            .unwrap();
        };
        let potion = "minecraft:potion";
        const STARTS: (bool, Option<usize>) = (true, Some(0));
        const NOTHING: (bool, Option<usize>) = (false, None);

        // Item.use tries consumption first, even when it fails at full hunger.
        let helmet = "minecraft:iron_helmet";
        let edible = [(component::CONSUMABLE, CONSUMED), (component::FOOD, MEAL)];
        hunger(game, 20);
        assert_eq!(right_click(game, helmet, &edible, &[]), NOTHING);
        hunger(game, 10);
        assert_eq!(right_click(game, helmet, &edible, &[]), STARTS);
        assert!(game.armor[0].is_none());

        // Consumable.canConsume: a stack with a `food` asks Player.canEat, any other doesn't.
        for (food, own, expected) in [
            (20, None, STARTS),
            (20, Some(FOOD), NOTHING),
            (20, Some(FOOD_WHEN_FULL), STARTS),
            (19, Some(FOOD), STARTS),
        ] {
            hunger(game, food);
            let added: Vec<_> = own.map(|own| (component::FOOD, own)).into_iter().collect();
            assert_eq!(
                right_click(game, potion, &added, &[]),
                expected,
                "food level {food}, food {own:?}"
            );
        }

        // Without a `consumable` it passes: the hand stays up and the off hand gets its turn.
        // `blocks_attacks` then raises it.
        let taken = [component::CONSUMABLE];
        assert_eq!(right_click(game, potion, &[], &taken), NOTHING);
        game.offhand = Some(ItemStack::new(potion, 1));
        let off_hand = (false, Some(OFFHAND_SLOT));
        assert_eq!(right_click(game, potion, &[], &taken), off_hand);
        game.offhand = None;
        let blocks = [(component::BLOCKS_ATTACKS, BLOCKS_ATTACKS)];
        assert_eq!(right_click(game, potion, &blocks, &taken), STARTS);

        // ItemStack.use starts the stack's cooldown after an instant use, not after one that
        // passes; ItemCooldowns then stops every stack of that group.
        let dash = (component::USE_COOLDOWN, DASH);
        assert_eq!(right_click(game, "minecraft:stick", &[dash], &[]), NOTHING);
        assert!(!game.cooldowns.is_on_cooldown("test:dash"));
        let at_once = [(component::CONSUMABLE, DRUNK_AT_ONCE), dash];
        assert_eq!(right_click(game, potion, &at_once, &[]), (true, None));
        assert!(game.cooldowns.is_on_cooldown("test:dash"));
        assert_eq!(right_click(game, potion, &[dash], &[]), NOTHING);
        assert_eq!(right_click(game, potion, &[], &[]), STARTS);

        // The same from the server's own cooldown.
        for (duration, expected) in [(0, STARTS), (100, NOTHING)] {
            game.handle_packet(C::Cooldown(Cooldown {
                group: "test:dash".into(),
                duration,
            }))
            .unwrap();
            assert_eq!(
                right_click(game, potion, &[dash], &[]),
                expected,
                "{duration}"
            );
        }

        // BlockItem.useOn: a block that can't go there, here into the player, is used instead
        // if the stack has a `consumable`. That use doesn't drop the hand (`Minecraft.startUseItem`
        // calls `itemUsed` after a `useItemOn` only when it swings).
        let ground = Arc::new(Chunk::empty(0, 0));
        game.world.chunks.insert((0, 0), ground);
        let stone = game.pack.assets.registry.default_state("minecraft:stone");
        game.world.set(0, 63, 3, stone.unwrap()).unwrap();
        game.forced_hit = Some(Hit {
            pos: [0, 63, 3],
            face: [0, 1, 0],
            point: [0.5, 64.0, 3.5],
            inside: false,
        });
        let head = "minecraft:player_head";
        assert_eq!(right_click(game, head, &[], &[]), NOTHING);
        let edible = [(component::CONSUMABLE, CONSUMED)];
        assert_eq!(right_click(game, head, &edible, &[]), (false, Some(0)));

        // `FoodProperties.onConsume` runs on the client too, before the server's next SetHealth.
        hunger(game, 10);
        let meal = [(component::CONSUMABLE, CONSUMED), (component::FOOD, MEAL)];
        assert_eq!(right_click(game, head, &meal, &[]), (false, Some(0)));
        let id = game.remote.as_ref().unwrap().entity_id;
        let event = crate::game::consume::USE_ITEM_COMPLETE_EVENT;
        game.handle_packet(C::EntityEvent(EntityEvent { id, event }))
            .unwrap();
        assert_eq!(game.using, None);
        assert_eq!(game.remote.as_ref().unwrap().health, (20.0, 14, 1.0));
    });
}

/// `SwingAnimationType`'s ids.
const NONE: u8 = 0;
const WHACK: u8 = 1;
const STAB: u8 = 2;

/// The type and duration of the swing that `click` starts.
fn swing(game: &mut Game<'_>, click: impl FnOnce(&mut Game<'_>)) -> (u8, i32) {
    game.swing = Default::default();
    click(game);
    let animation = game.swing.current.expect("a swing").animation;
    (animation.kind, animation.duration)
}

/// `Minecraft.startAttack` swings with `ItemStack.getAttackAnimation`: what the server gave the
/// stack, else its item's.
#[test]
#[ignore = "daily"]
fn a_left_click_swings_the_way_the_server_gave_the_item() {
    with_game(|game| {
        let _connection = connect_menu_test(game);
        spawn_menu_test(game);
        game.selected = 0;
        let at = horizon_core::geometry::Vec3::new(0.5, 64.0, 3.5);
        game.player = Some(PlayerMotion::new(game.motion, at).unwrap());
        let mut swings = |item: &str, added: &[(i32, &[u8])], removed: &[i32]| {
            hold(game, item, added, removed);
            game.hand_input.clicks.miss_time = 0;
            game.hand_strength.ticker = 100;
            swing(game, |game| {
                game.remote_start_attack();
            })
        };
        let own = component::ATTACK_ANIMATION;
        let (stick, spear) = ("minecraft:stick", "minecraft:iron_spear");
        assert_eq!(swings(stick, &[], &[]), (WHACK, 6));
        assert_eq!(swings(stick, &[(own, &[NONE, 6])], &[]), (NONE, 6));
        assert_eq!(swings(stick, &[(own, &[STAB, 17])], &[]), (STAB, 17));
        assert_eq!(swings(spear, &[], &[]), (STAB, 19));
        assert_eq!(swings(spear, &[(own, &[WHACK, 4])], &[]), (WHACK, 4));
        assert_eq!(swings(spear, &[], &[own]), (WHACK, 6));
    });
}

/// `Minecraft.startUseItem` swings with `ItemStack.getInteractAnimation`, in a world of the
/// player's own and on a server; no other swing takes it.
#[test]
#[ignore = "daily"]
fn a_right_click_swings_the_way_the_stack_says() {
    with_game(|game| {
        game.selected = 0;
        let at = horizon_core::geometry::Vec3::new(0.5, 64.0, 3.5);
        game.player = Some(PlayerMotion::new(game.motion, at).unwrap());
        let snowball = "minecraft:snowball";
        let mut stack = ItemStack::new(snowball, 1);
        let stab = serde_json::json!({"type": "stab", "duration": 17});
        let stab = horizon_core::json_nbt::json_to_tag(&stab).unwrap();
        stack
            .data_mut()
            .set_other("minecraft:interact_animation", Some(stab));
        game.inventory[0] = Some(stack);
        let click = |game: &mut Game<'_>| {
            game.use_item().unwrap();
        };
        assert_eq!(swing(game, click), (STAB, 17));
        assert_eq!(swing(game, |game| game.swing_arm()), (WHACK, 6));

        let _connection = connect_menu_test(game);
        spawn_menu_test(game);
        game.player = Some(PlayerMotion::new(game.motion, at).unwrap());
        let click = |game: &mut Game<'_>| game.remote_use(mod_api::InteractionAttempt::Press);
        hold(game, snowball, &[], &[]);
        assert_eq!(swing(game, click), (WHACK, 6));
        let own = component::INTERACT_ANIMATION;
        hold(game, snowball, &[(own, &[STAB, 17])], &[]);
        assert_eq!(swing(game, click), (STAB, 17));
        assert_eq!(swing(game, |game| game.swing_arm()), (WHACK, 6));
    });
}

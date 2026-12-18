//! `AbstractMountInventoryMenu.stillValid` asks
//! `player.isWithinEntityInteractionRange(mount, 4.0)`, the player's eyes to
//! the mount's box against the entity interaction range plus 4: a donkey's
//! menu stays open at 6.5 blocks and closes past 7, not at the 4.5 a
//! centre-to-centre check gives. A server's guest is checked by
//! `Game::lan_mount_valid`, the window's own copy by `Game::tick_mount_menu`.
use super::super::*;
use horizon_client::{
    lan::{Joined, PlayerSender, guest::Guest},
    mobs::{Mob, Species},
    motion::PlayerMotion,
};
use horizon_core::geometry::Vec3;
use horizon_protocol::packets::configuration::ClientInformation;
use std::sync::{Arc, atomic::AtomicI32, mpsc};

const DONKEY: u32 = 7;

/// A player at `(8.5, 64, 8.5)` with a tamed, chested donkey's menu open, its
/// box `gap` blocks from the eyes along +x.
fn game_with_open_donkey<'a>(
    gap: f64,
    resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>,
) -> Game<'a> {
    let mut game = crate::game::game_tests::tests::server_game(resources);
    game.player =
        Some(PlayerMotion::new(game.motion, Vec3::new(8.5, 64.0, 8.5)).expect("a player"));
    let kind = game
        .res
        .mob_types()
        .get("minecraft:donkey")
        .expect("a donkey type")
        .clone();
    let mut mob = Mob::new(DONKEY, kind, Vec3::new(8.5, 64.0, 8.5), 0.0);
    mob.extra.tame = true;
    mob.extra.chested = true;
    assert_eq!(mob.species(), Species::Donkey);
    game.mobs.push(mob);
    game.mobs[0].position.x = 8.5 + gap + f64::from(game.mobs[0].width()) / 2.0;
    game.open_mount_menu(0);
    assert_eq!(
        game.mount_menu.opened_mob(),
        Some(DONKEY),
        "the donkey's menu did not open"
    );
    game
}

/// `Player.isWithinEntityInteractionRange(mount, 4.0)`: 3 + 4 blocks from the
/// eyes to the box, so a mount moved 5 blocks and then 6.5 blocks away keeps
/// its menu open.
#[test]
#[ignore = "daily"]
fn a_mount_moved_five_blocks_away_keeps_its_menu_open() {
    let mut resources = None;
    let mut game = game_with_open_donkey(5.0, &mut resources);
    game.tick_mount_menu();
    assert_eq!(
        game.mount_menu.opened_mob(),
        Some(DONKEY),
        "the menu closed 5 blocks from the donkey's box"
    );
    game.mobs[0].position.x += 1.5;
    game.tick_mount_menu();
    assert_eq!(
        game.mount_menu.opened_mob(),
        Some(DONKEY),
        "the menu closed 6.5 blocks from the donkey's box"
    );
    assert!(game.screen == Screen::Inventory, "the screen left the menu");
}

/// Past the entity interaction range plus 4 (7 blocks from the box) the menu
/// closes.
#[test]
#[ignore = "daily"]
fn a_mount_past_seven_blocks_closes_its_menu() {
    let mut resources = None;
    let mut game = game_with_open_donkey(7.5, &mut resources);
    game.tick_mount_menu();
    assert_eq!(
        game.mount_menu.opened_mob(),
        None,
        "the menu stayed open 7.5 blocks from the donkey's box"
    );
    assert!(game.screen == Screen::Playing, "the menu's screen stayed");
}

/// A tamed, chested donkey at `(8.5, 64, 8.5)` and a guest whose eyes are
/// `gap` blocks east of its box (the box's east face is at 8.5 + its half
/// width, and the eyes sit inside its height).
fn guest_beside_a_donkey<'a>(
    gap: f64,
    resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>,
) -> (Game<'a>, Guest) {
    let mut game = crate::game::game_tests::tests::server_game(resources);
    let kind = game
        .res
        .mob_types()
        .get("minecraft:donkey")
        .expect("a donkey type")
        .clone();
    let mut mob = Mob::new(DONKEY, kind, Vec3::new(8.5, 64.0, 8.5), 0.0);
    mob.extra.tame = true;
    mob.extra.chested = true;
    game.mobs.push(mob);
    let (tx, _rx) = mpsc::channel();
    let mut guest = Guest::new(
        Joined {
            conn: 2,
            uuid: 2,
            name: "ReachGuest".into(),
            properties: Vec::new(),
            info: ClientInformation::new(2),
            brand: "test".into(),
            sender: PlayerSender::new(tx, Arc::default()),
            latency: Arc::new(AtomicI32::new(0)),
            address: "127.0.0.1:25565".parse().unwrap(),
            expected: false,
        },
        2,
        [8.5, 64.0, 8.5],
        2,
    );
    guest.dimension = "minecraft:overworld".into();
    guest.placed = true;
    guest.loaded = true;
    guest.position = [box_face(&game) + gap, 64.0, 8.5];
    (game, guest)
}

/// The east face of the donkey's box at `(8.5, 64, 8.5)`.
fn box_face(game: &Game<'_>) -> f64 {
    8.5 + f64::from(game.mobs[0].width()) / 2.0
}

/// A server checks its guest's mount menu against the guest's own entity
/// interaction range (`Player.isWithinEntityInteractionRange(mount, 4.0)`):
/// 3 + 4 blocks in survival, 5 + 4 in creative.
#[test]
#[ignore = "daily"]
fn a_guests_mount_menu_holds_to_its_own_entity_interaction_range_plus_four() {
    let mut resources = None;
    let (game, mut guest) = guest_beside_a_donkey(6.5, &mut resources);
    assert!(
        game.lan_mount_valid(&guest, DONKEY, 5),
        "the menu closed 6.5 blocks from the donkey's box"
    );
    guest.position[0] = box_face(&game) + 7.5;
    assert!(
        !game.lan_mount_valid(&guest, DONKEY, 5),
        "the menu stayed open 7.5 blocks from the donkey's box"
    );
    // Creative's entity interaction range is 5, so the menu holds to 9.
    guest.game_mode = 1;
    guest.position[0] = box_face(&game) + 8.0;
    assert!(
        game.lan_mount_valid(&guest, DONKEY, 5),
        "a creative guest's menu closed 8 blocks from the donkey's box"
    );
    guest.position[0] = box_face(&game) + 9.5;
    assert!(
        !game.lan_mount_valid(&guest, DONKEY, 5),
        "a creative guest's menu stayed open 9.5 blocks from the donkey's box"
    );
}

/// A bundle holding `inside` (or empty), as a click would carry it.
fn bundle_holding(game: &Game<'_>, inside: Option<ItemStack>) -> ItemStack {
    use horizon_client::bundle::Contents;
    let mut bundle = ItemStack::new("minecraft:bundle", 1);
    if let Some(mut stack) = inside {
        let mut contents = Contents::of(game.res.items(), &bundle).expect("a bundle");
        let count = stack.count;
        assert_eq!(
            contents.try_insert(game.res.items(), &mut stack, true),
            count
        );
        contents.store(&mut bundle);
    }
    bundle
}

/// What a bundle stack holds, as `(item, count)` pairs.
fn bundle_contents(game: &Game<'_>, stack: &ItemStack) -> Vec<(String, u32)> {
    use horizon_client::bundle::Contents;
    Contents::of(game.res.items(), stack)
        .map(|c| {
            c.items()
                .iter()
                .map(|s| (s.item.to_string(), s.count))
                .collect()
        })
        .unwrap_or_default()
}

/// `doClick` PICKUP asks a bundle first (`tryItemClickBehaviourOverride`),
/// on a mount menu too: a carried bundle absorbs the chest slot's stack
/// instead of swapping with it, a bundle in the slot absorbs the carried
/// stack, and a right click takes the bundle's next stack out into the
/// empty slot.
#[test]
#[ignore = "daily"]
fn a_bundle_takes_a_mount_menu_click_before_the_plain_pickup() {
    let dirt = || ItemStack::new("minecraft:dirt", 3);
    // The carried bundle left-clicked on a filled chest slot: the dirt
    // goes inside, the bundle stays on the cursor.
    let mut resources = None;
    let mut game = game_with_open_donkey(0.0, &mut resources);
    game.carried = Some(bundle_holding(&game, None));
    *game.mount_slot_mut(super::CHEST) = Some(dirt());
    game.click_filtered(super::CHEST, false);
    assert!(
        game.mount_slot(super::CHEST).is_none(),
        "the dirt left the chest slot for the bundle"
    );
    let held = game.carried.clone().expect("the bundle stays carried");
    assert_eq!(held.item.to_string(), "minecraft:bundle");
    assert_eq!(
        bundle_contents(&game, &held),
        [("minecraft:dirt".to_owned(), 3)],
        "the bundle holds the dirt"
    );
    drop(game);
    // A bundle in the chest slot left-clicked with dirt on the cursor:
    // the dirt goes inside, the bundle stays in the slot.
    let mut resources = None;
    let mut game = game_with_open_donkey(0.0, &mut resources);
    game.carried = Some(dirt());
    *game.mount_slot_mut(super::CHEST) = Some(bundle_holding(&game, None));
    game.click_filtered(super::CHEST, false);
    assert_eq!(
        game.carried, None,
        "the dirt left the cursor for the bundle"
    );
    let slotted = game
        .mount_slot(super::CHEST)
        .clone()
        .expect("the bundle stays in the slot");
    assert_eq!(slotted.item.to_string(), "minecraft:bundle");
    assert_eq!(
        bundle_contents(&game, &slotted),
        [("minecraft:dirt".to_owned(), 3)],
        "the slotted bundle holds the dirt"
    );
    drop(game);
    // The carried bundle right-clicked on the empty chest slot: its next
    // stack comes out into the slot, not the bundle itself.
    let mut resources = None;
    let mut game = game_with_open_donkey(0.0, &mut resources);
    game.carried = Some(bundle_holding(&game, Some(dirt())));
    game.click_filtered(super::CHEST, true);
    let slotted = game
        .mount_slot(super::CHEST)
        .clone()
        .expect("the dirt comes out into the slot");
    assert_eq!(
        (slotted.item.to_string(), slotted.count),
        ("minecraft:dirt".to_owned(), 3)
    );
    let held = game.carried.clone().expect("the bundle stays carried");
    assert_eq!(held.item.to_string(), "minecraft:bundle");
    assert!(
        bundle_contents(&game, &held).is_empty(),
        "the bundle is empty after"
    );
}

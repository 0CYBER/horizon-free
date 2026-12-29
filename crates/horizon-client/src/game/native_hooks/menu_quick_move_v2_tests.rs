#![cfg(test)]
//! `BlockEntityPart::menu_quick_move_v2`: a mod that takes a whole shift-clicked stack empties its
//! slot, for a guest and for the world's owner, and no click makes or loses an item, whatever a
//! mod moved before it let the click pass or a listener refused.
use crate::game::Game;
use horizon_client::{
    containers::{BlockEntity, ModBlockEntity, ModBlockEntityFields},
    items::ItemStack,
    menu::Input,
};
use horizon_protocol::packets::play;
use mod_api::{
    BlockEntityPart, BlockPart, ENTITY_ITEMS, Flow, Hand, Hooks, HostTransaction, ItemPlace,
    ItemResource, MenuPart, MenuQuickMoveEvent, MenuQuickMoveV2Event, MenuSlotPlace, MenuSlotWrite,
    ModEntry, Registrar, RegistrationContext, ServerHost,
};
use std::sync::{Arc, Mutex};

const BLOCK: &str = "quick_probe:bin";
const MENU: &str = "minecraft:generic_9x1";
const POS: (i32, i32, i32) = (3, 64, 4);

/// The guest whose backpack, a shulker box in hand, stands open: another container to move to.
const NEIGHBOUR: u32 = 13;
fn backpack(slot: usize) -> ItemPlace {
    ItemPlace::Nested {
        parent: Box::new(ItemPlace::PlayerHand {
            player: u128::from(NEIGHBOUR),
            hand: Hand::Main,
        }),
        slot,
    }
}

/// Moves `stack` whole into the backpack, in a transaction that ends well as far as it can see.
fn to_backpack(host: &mut dyn ServerHost, stack: mod_api::ItemStack) {
    let moved: Result<u32, ()> = host.transaction(|host, tx| {
        Ok(backpack(0).insert(host, tx, &ItemResource::of(&stack), stack.count()))
    });
    assert_eq!(moved, Ok(stack.count()));
}

/// A minecart whose one slot only a mod's own handler knows, and the player who looks into it.
const CART: u32 = 700;
const WATCHER: u32 = 14;
static LOAD: Mutex<Option<mod_api::ItemStack>> = Mutex::new(None);

struct Load;
impl mod_api::ResourceHandler<ItemResource> for Load {
    fn size(&self, _: &mut dyn ServerHost) -> usize {
        1
    }
    fn resource(&self, _: &mut dyn ServerHost, _: usize) -> Option<ItemResource> {
        LOAD.lock().unwrap().as_ref().map(ItemResource::of)
    }
    fn amount(&self, _: &mut dyn ServerHost, _: usize) -> u32 {
        LOAD.lock().unwrap().as_ref().map_or(0, |load| load.count())
    }
    fn capacity(&self, _: &mut dyn ServerHost, _: usize, _: &ItemResource) -> u32 {
        64
    }
    fn insert(
        &self,
        _: &mut dyn ServerHost,
        _: &mod_api::Transaction,
        _: usize,
        resource: &ItemResource,
        amount: u32,
    ) -> u32 {
        let mut load = LOAD.lock().unwrap();
        assert!(load.is_none());
        let mut stack = resource.as_stack().clone();
        stack.set_count(amount).unwrap();
        *load = Some(stack);
        amount
    }
    fn extract(
        &self,
        _: &mut dyn ServerHost,
        _: &mod_api::Transaction,
        _: usize,
        _: &ItemResource,
        _: u32,
    ) -> u32 {
        0
    }
}

/// Refuses the commit of a diamond put in the open backpack.
struct NoDiamonds;
#[mod_api::horizon_part]
impl MenuPart for NoDiamonds {
    fn menu_slot_changed(
        &self,
        host: &dyn mod_api::Host,
        event: &mut mod_api::MenuSlotChangedEvent<'_>,
    ) {
        let stack = event.context.slot(mod_api::MenuContainer::Main, 0);
        if stack.is_some_and(|stack| stack.item().id(host).as_str() == "minecraft:diamond") {
            event.writes.push(MenuSlotWrite::new(99, None));
        }
    }
}

/// Asked before `Bin`: changes everything it can, then lets the click be.
struct Meddler;
#[mod_api::horizon_part]
impl BlockPart for Meddler {}
#[mod_api::horizon_part]
impl BlockEntityPart for Meddler {
    fn menu_quick_move_v2(
        &self,
        host: &mut dyn ServerHost,
        event: &mut MenuQuickMoveV2Event<'_>,
    ) -> Flow {
        let stack = event.stack.take().unwrap();
        to_backpack(host, stack.clone());
        event.entity.items[7] = Some(stack);
        event.entity.data.push(1);
        event
            .entity
            .nbt
            .insert("meddled".into(), mod_api::Tag::Int(1));
        event.slot = 0;
        Flow::Continue
    }
}

fn assert_as_it_came(entity: &mod_api::ModBlockEntityView<'_>) {
    assert_eq!(entity.items[7], None);
    assert!(entity.data.is_empty() && entity.nbt.is_empty());
}

/// Iron goes whole to the block's last slot, or from another block slot to the sixth; 32 clay is
/// taken; dirt is moved but the click not taken, so the older hook takes all but one of it;
/// diamonds go to the backpack, whose listener refuses them; emeralds go whole into the cart.
struct Bin;
#[mod_api::horizon_part]
impl BlockPart for Bin {}
#[mod_api::horizon_part]
impl BlockEntityPart for Bin {
    fn screen(
        &self,
        _: &dyn mod_api::Host,
        _: &mut mod_api::ScreenEvent<'_>,
    ) -> Option<mod_api::Screen> {
        Some(mod_api::Screen {
            slots: (0..9).map(|i| Some([18.0 * i as f32, 18.0])).collect(),
            ..Default::default()
        })
    }
    fn menu_quick_move_v2(
        &self,
        host: &mut dyn ServerHost,
        event: &mut MenuQuickMoveV2Event<'_>,
    ) -> Flow {
        assert_as_it_came(&event.entity);
        let held = event.stack.as_ref().unwrap();
        match held.item().id(host).as_str() {
            "minecraft:iron_ingot" => {
                let to = if event.slot < event.container_slots {
                    5
                } else {
                    8
                };
                event.entity.items[to] = event.stack.take();
                Flow::Cancel
            }
            "minecraft:clay_ball" => {
                let split = event.stack.take().unwrap().split(32);
                event.entity.items[0] = split.taken;
                *event.stack = split.remainder;
                Flow::Cancel
            }
            "minecraft:diamond" => {
                to_backpack(host, event.stack.take().unwrap());
                event.entity.data.push(2);
                Flow::Cancel
            }
            "minecraft:emerald" => {
                let stack = event.stack.take().unwrap();
                let cart = host.entity(CART).unwrap();
                let load = cart.capability(host, &ENTITY_ITEMS, ()).unwrap();
                let moved: Result<u32, ()> = host.transaction(|host, tx| {
                    Ok(load.insert(host, tx, 0, &ItemResource::of(&stack), stack.count()))
                });
                assert_eq!(moved, Ok(stack.count()));
                Flow::Cancel
            }
            "minecraft:dirt" => {
                event.entity.items[1] = event.stack.take();
                Flow::Continue
            }
            _ => Flow::Continue,
        }
    }
    fn menu_quick_move(
        &self,
        host: &mut dyn ServerHost,
        event: &mut MenuQuickMoveEvent<'_>,
    ) -> Flow {
        assert_as_it_came(&event.entity);
        match event.stack.item().id(host).as_str() {
            "minecraft:dirt" => {
                let split = event.stack.clone().split(event.stack.count() - 1);
                assert_eq!(event.entity.items[1], None, "an untaken move is undone");
                event.entity.items[2] = split.taken;
                event.stack.set_count(1).unwrap();
                Flow::Cancel
            }
            "minecraft:gold_ingot" | "minecraft:diamond" => Flow::Continue,
            taken => panic!("{taken} was taken before"),
        }
    }
}

struct Probe;
#[mod_api::__subscriptions]
impl Hooks for Probe {
    fn blocks(&self, _: &RegistrationContext, event: &mut mod_api::BlocksEvent<'_>) {
        event
            .blocks
            .push(mod_api::Block::new(BLOCK, "minecraft:stone"));
    }
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        let block = r.block_key(BLOCK);
        r.block_container(
            &block,
            mod_api::ModContainer {
                slots: 9,
                menu: Some(MENU.into()),
                ..Default::default()
            },
        );
        let kind = r.block_entity_type("bin").blocks(&[BLOCK]).build();
        r.block_entity_part(&kind, Meddler).unwrap();
        r.block_entity_part(&kind, Bin).unwrap();
        let shulker_box = r.item_key("minecraft:shulker_box");
        r.item_container(&shulker_box, |_: &dyn mod_api::Host| Some(27));
        r.menu_part("minecraft:generic_9x3", NoDiamonds);
        r.entity_capability(&ENTITY_ITEMS, "minecraft:minecart", |_, _, ()| {
            Some(Box::new(Load))
        });
    }
}

/// Opens the neighbour's backpack, the first slot of the menu backed by the box's.
fn open_backpack(game: &mut Game<'_>) {
    let hub = &mut game.lan.as_mut().unwrap().hub;
    hub.update_guest(NEIGHBOUR, |guest| {
        guest.selected = 0;
        guest.inventory[0] = Some(ItemStack::new("minecraft:shulker_box", 1));
    })
    .unwrap();
    let uuid = u128::from(NEIGHBOUR);
    let host: &mut dyn ServerHost = game;
    let title = mod_api::Text::literal("pack");
    let window = host
        .open_menu(uuid, 3, title, Vec::new(), mod_api::MenuReplace::CloseFirst)
        .unwrap()
        .unwrap();
    let player = host.player(uuid).unwrap();
    let hand = Hand::Main;
    let places = vec![MenuSlotPlace::HeldItem { hand, slot: 0 }];
    player.back_mod_menu_slots(host, window, places).unwrap();
}

type Slots = Vec<Option<ItemStack>>;

/// The filled slots of the block and of the clicking player's inventory, as (slot, item, count).
type Filled = Vec<(usize, String, u32)>;
fn filled(slots: &[Option<ItemStack>]) -> Filled {
    (slots.iter().enumerate())
        .filter_map(|(i, s)| s.as_ref().map(|s| (i, s.item.to_string(), s.count)))
        .collect()
}

fn block(game: &Game<'_>) -> Slots {
    let Some(BlockEntity::Mod(entity)) = game.world.block_entities.get(&POS) else {
        panic!("the block keeps its entity");
    };
    entity.items.clone()
}

fn set_block(game: &mut Game<'_>, slot: Option<(usize, &ItemStack)>) {
    let mut items = vec![None; 9];
    if let Some((slot, stack)) = slot {
        items[slot] = Some(stack.clone());
    }
    let fields = ModBlockEntityFields {
        items,
        ..Default::default()
    };
    let entity = ModBlockEntity::new("quick_probe:bin".into(), fields);
    game.world
        .block_entities
        .insert(POS, BlockEntity::Mod(Box::new(entity)));
}

/// Where a stack is shift-clicked: an inventory slot, or a slot of the block.
#[derive(Clone, Copy, Debug)]
enum From {
    Inventory(usize),
    Block(usize),
}

/// Shift-clicks a stack in the open menu and gives every filled slot after it: the block's, then
/// the inventory's.
fn shift_click(
    game: &mut Game<'_>,
    guest: Option<u32>,
    from: From,
    stack: &ItemStack,
) -> (Filled, Filled) {
    let mut inventory: Slots = vec![None; 36];
    if let From::Inventory(i) = from {
        inventory[i] = Some(stack.clone());
    }
    let in_block = match from {
        From::Block(slot) => Some((slot, stack)),
        From::Inventory(_) => None,
    };
    let pos = [POS.0, POS.1, POS.2];
    let after = if let Some(conn) = guest {
        set_block(game, in_block);
        let hub = &mut game.lan.as_mut().unwrap().hub;
        hub.update_guest(conn, |guest| {
            guest.inventory = inventory.clone();
        })
        .unwrap();
        assert!(game.lan_open_container(conn, POS));
        let guest = game.lan.as_ref().unwrap().hub.guest(conn).unwrap();
        let menu = guest.menu.as_ref().unwrap();
        let slot = match from {
            From::Block(slot) => slot,
            From::Inventory(i @ 0..9) => 9 + 27 + i,
            From::Inventory(i) => i,
        };
        let click = play::ContainerClick {
            container: menu.window,
            state: menu.state,
            slot: slot as i16,
            button: 0,
            input: 1,
            changed: Vec::new(),
            carried: None,
        };
        game.lan_guest_packet(conn, play::Serverbound::ContainerClick(click));
        let guest = game.lan.as_ref().unwrap().hub.guest(conn).unwrap();
        let after = guest.inventory.to_vec();
        game.guest_close_all(conn);
        after
    } else {
        set_block(game, in_block);
        game.inventory = inventory;
        game.open_block_effect_menu(pos);
        // The block's slots are the ones its screen shows.
        game.open_native_screen(POS, Some(POS), 1, MENU, None)
            .unwrap();
        assert!(game.native_screen_shown());
        let slot = match from {
            From::Block(slot) => 300 + slot,
            From::Inventory(i) => i,
        };
        let took = game.click_open_inventory(Some(slot), 0, Input::QuickMove);
        assert!(took, "{stack:?} at {from:?}");
        let after = game.inventory.to_vec();
        game.close_container();
        after
    };
    (filled(&block(game)), filled(&after))
}

/// Runs `test` in a process of its own, with the block in the world and the backpack open.
/// `name` is the test's.
fn with_probe(name: &str, test: impl FnOnce(&mut Game<'_>)) {
    if crate::game::native_entity_refs::tests::run_fresh_cases(
        &format!("game::native_hooks::menu_quick_move_v2_tests::{name}"),
        "HORIZON_MENU_QUICK_MOVE_CHILD",
        &["clicks"],
    ) {
        return;
    }
    let mods: mod_api::Mods = vec![ModEntry::new("quick_probe", Box::new(Probe))].into();
    mod_platform::__private::install(mods.clone());
    crate::game::api_values::install_parts(&mods).unwrap();
    mod_api::__private::mark_game_thread();
    let base = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let root = crate::game::mods::content_root(&base, &Default::default()).unwrap();
    crate::game::native_guest_turn_tests::with_guests_at(root.prepared().to_owned(), |game| {
        let chunk = horizon_client::chunk::Chunk::empty(0, 0);
        game.world.chunks.insert((0, 0), Arc::new(chunk));
        let containers = game.native_containers();
        game.world.block_entities.set_mod_containers(containers);
        let state = game.pack.assets.registry.default_state(BLOCK).unwrap();
        game.world.set(POS.0, POS.1, POS.2, state).unwrap();
        open_backpack(game);
        test(game);
    });
}

#[test]
#[ignore = "daily"]
fn a_shift_click_a_mod_takes_whole_empties_the_slot() {
    with_probe("a_shift_click_a_mod_takes_whole_empties_the_slot", |game| {
        // (where, item, count, the block's filled slots after, the inventory's)
        type Left = &'static [(usize, u32)];
        let cases: [(From, &str, u32, Left, Left); 7] = [
            (From::Inventory(0), "iron_ingot", 64, &[(8, 64)], &[]),
            (From::Inventory(20), "iron_ingot", 1, &[(8, 1)], &[]),
            (From::Block(3), "iron_ingot", 7, &[(5, 7)], &[]),
            (From::Inventory(4), "clay_ball", 40, &[(0, 32)], &[(4, 8)]),
            // The newer hook lets the click be, so the older one is asked as before.
            (From::Inventory(5), "dirt", 10, &[(2, 9)], &[(5, 1)]),
            // Neither takes it: the game's own routing.
            (From::Inventory(6), "gold_ingot", 5, &[(0, 5)], &[]),
            // Taken, but the other container's listener refuses it: as if neither took it.
            (From::Inventory(7), "diamond", 3, &[(0, 3)], &[]),
        ];
        for guest in [Some(12), None] {
            for (from, item, count, in_block, in_inventory) in cases {
                if guest.is_none() && matches!(item, "gold_ingot" | "diamond") {
                    continue; // The screen, not this click, routes the owner's.
                }
                let id = format!("minecraft:{item}");
                let named = |slots: Left| -> Filled {
                    slots.iter().map(|&(i, n)| (i, id.clone(), n)).collect()
                };
                let after = shift_click(game, guest, from, &ItemStack::new(&id, count));
                assert_eq!(
                    after,
                    (named(in_block), named(in_inventory)),
                    "{count} {item} at {from:?}, guest {guest:?}: (block, inventory)"
                );
                let host: &mut dyn ServerHost = game;
                assert_eq!(backpack(0).amount(host), 0, "{item} left in the backpack");
            }
        }
    });
}

/// Another player looks into a mod entity while a shift-click puts a stack there whole: it shows
/// in their menu. A click that is undone asks for no look at it.
#[test]
#[ignore = "daily"]
fn what_a_shift_click_puts_in_a_mod_entity_shows_to_who_looks_into_it() {
    use crate::game::minecarts::{CartKind, Minecart};
    use horizon_client::lan::menu::NativeMenuEvent;
    let name = "what_a_shift_click_puts_in_a_mod_entity_shows_to_who_looks_into_it";
    with_probe(name, |game| {
        let at = horizon_core::geometry::Vec3::new(0.5, 63.0, 0.5);
        game.carts.push(Minecart::new(CART, CartKind::Rideable, at));
        let mut watcher = crate::game::native_item_places::tests::guest(WATCHER);
        watcher.dimension = game.dim.id().into();
        let uuid = watcher.uuid;
        game.lan.as_mut().unwrap().hub.guests.push(watcher);
        let host: &mut dyn ServerHost = game;
        let title = mod_api::Text::literal("cart");
        // Two rows: a menu a mod listens to, as to the backpack's three, is looked at anyway.
        let window = host
            .open_menu(uuid, 2, title, Vec::new(), mod_api::MenuReplace::CloseFirst)
            .unwrap()
            .unwrap();
        let entity = host.entity(CART).unwrap();
        let places = vec![MenuSlotPlace::EntityItems { entity, slot: 0 }];
        let player = host.player(uuid).unwrap();
        player.back_mod_menu_slots(host, window, places).unwrap();
        game.run_native_menu_events();
        let shown = |game: &Game<'_>| {
            let guest = game.lan.as_ref().unwrap().hub.guest(WATCHER).unwrap();
            guest.native_menu[0].as_ref().map_or(0, |stack| stack.count)
        };
        let looks = |game: &Game<'_>| {
            let hub = &game.lan.as_ref().unwrap().hub;
            (hub.native_menu_events.iter())
                .filter(|event| {
                    matches!(event, NativeMenuEvent::PlacesChanged { uuid: at, .. } if *at == uuid)
                })
                .count()
        };

        for guest in [Some(12), None] {
            // A listener refuses the outermost commit.
            if guest.is_some() {
                let diamonds = ItemStack::new("minecraft:diamond", 3);
                shift_click(game, guest, From::Inventory(7), &diamonds);
                assert_eq!((looks(game), shown(game)), (0, 0), "refused");
            }
            let emeralds = ItemStack::new("minecraft:emerald", 5);
            let after = shift_click(game, guest, From::Inventory(3), &emeralds);
            assert_eq!(after, (Vec::new(), Vec::new()), "guest {guest:?}");
            assert_eq!(looks(game), 1, "guest {guest:?}");
            game.run_native_menu_events();
            assert_eq!(shown(game), 5, "guest {guest:?}");

            *LOAD.lock().unwrap() = None;
            let host: &mut dyn ServerHost = game;
            let _: Result<(), ()> = host.transaction(|_, _| Ok(()));
            game.run_native_menu_events();
            assert_eq!((looks(game), shown(game)), (0, 0));
        }
    });
}

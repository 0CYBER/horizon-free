//! The per-tick menu slot sync of #15791: a slot that did not change costs no
//! packet, and a change inside a stack (a shulker's contents) still reaches
//! the client, deep comparison and all.
use super::*;
use crate::lan::menu::{Menu, Slots};
use horizon_protocol::buf::Codec;
use horizon_protocol::item::{Component, Template, component};

/// A shulker box holding 27 stacks of its own: copying it copies all of them,
/// which is what the sync used to do for every slot of every guest every tick.
fn shulker(fill: u32) -> ItemStack {
    let mut stack = ItemStack::new("minecraft:shulker_box", 1);
    stack.data_mut().container = (0..27)
        .map(|k| (k, ItemStack::new("minecraft:stone", fill + k as u32)))
        .collect();
    stack
}

/// The slots of a guest's own ender chest need no block behind them, so the
/// menu opens with nothing but a window and a size.
fn ender_menu(window: i32) -> Menu {
    Menu {
        window,
        kind: 0,
        pos: None,
        slots: Slots::Ender,
        size: 27,
        state: 0,
        sent: Vec::new(),
        drag: None,
        sent_data: Vec::new(),
        hidden: Vec::new(),
        mod_type: None,
        registry_id: "minecraft:generic_9x3".into(),
        craft: None,
        links: Vec::new(),
        asks_still_valid: false,
        block_entity_generation: None,
    }
}

/// What a shulker's `minecraft:container` component holds, as the packet
/// carries it: each filled slot and the count it was sent with. `None` when
/// the stack goes out without its contents.
fn shulker_contents(item: &horizon_protocol::item::Stack) -> Option<Vec<(usize, i32)>> {
    let (_, contents) = item
        .added
        .iter()
        .find(|(kind, _)| *kind == component::CONTAINER)?;
    let Component::Raw(bytes) = contents else {
        return None;
    };
    let mut reader = horizon_protocol::buf::Reader::new(bytes);
    let mut slots = Vec::new();
    for slot in 0..reader.count(256).ok()? {
        if reader.bool().ok()? {
            let stack: horizon_protocol::item::Stack = Template::read(&mut reader).ok()?;
            slots.push((slot, stack.count));
        }
    }
    Some(slots)
}

/// The `ContainerSetSlot` packets the guest was sent since the last drain.
fn slots_sent(rx: &std::sync::mpsc::Receiver<crate::lan::Out>) -> Vec<play::ContainerSetSlot> {
    let mut bodies = Vec::new();
    while let Ok(out) = rx.try_recv() {
        match out {
            crate::lan::Out::Packet(body) => bodies.push(body),
            crate::lan::Out::Packets(batch) => bodies.extend(batch),
            crate::lan::Out::Disconnect(_) => {}
        }
    }
    let mut sent = Vec::new();
    for body in bodies {
        let mut reader = horizon_protocol::buf::Reader::new(&body);
        let id = reader.varint().unwrap();
        if let C::ContainerSetSlot(packet) = C::decode(id, reader.rest()).unwrap() {
            sent.push(packet);
        }
    }
    sent
}

/// The `SetCursorItem` packets the guest was sent since the last drain.
fn cursor_sent(rx: &std::sync::mpsc::Receiver<crate::lan::Out>) -> Vec<play::SetCursorItem> {
    let mut bodies = Vec::new();
    while let Ok(out) = rx.try_recv() {
        match out {
            crate::lan::Out::Packet(body) => bodies.push(body),
            crate::lan::Out::Packets(batch) => bodies.extend(batch),
            crate::lan::Out::Disconnect(_) => {}
        }
    }
    let mut sent = Vec::new();
    for body in bodies {
        let mut reader = horizon_protocol::buf::Reader::new(&body);
        let id = reader.varint().unwrap();
        if let C::SetCursorItem(packet) = C::decode(id, reader.rest()).unwrap() {
            sent.push(packet);
        }
    }
    sent
}

/// The inventory menu (`ContainerSetSlot` window 0): the client is told the
/// slots it was never sent, nothing more when the tick changed nothing, and
/// only the slot whose stack changed underneath, its contents included.
#[test]
fn the_inventory_menu_syncs_the_slots_that_changed_and_no_others() {
    let (mut hub, rx) = hub_with_a_guest();
    hub.guests.update(0, |g| {
        // Menu slot 0 (crafting result) and 20 (main inventory, index 20).
        g.craft_result = Some(shulker(0));
        g.inventory[20] = Some(shulker(100));
    });
    // A fresh guest: no slot is in `menu_sent`, so the ones holding a stack go
    // out on the first sync, and the empty ones stay unsent.
    hub.sync_player_state(0);
    let first = slots_sent(&rx);
    let first_slots: Vec<i16> = first.iter().map(|p| p.slot).collect();
    assert_eq!(first_slots, [0, 20], "the slots never sent, in order");
    assert!(first.iter().all(|p| p.container == 0), "the inventory menu");
    assert!(
        first
            .iter()
            .all(|p| p.item.as_ref().is_some_and(|item| item.count == 1)),
        "each slot goes out whole"
    );
    let state = hub.guests[0].menu_state;
    // The steady tick: the same stacks, so the client hears nothing.
    hub.sync_player_state(0);
    assert!(
        slots_sent(&rx).is_empty(),
        "an unchanged tick sends no slot"
    );
    assert_eq!(hub.guests[0].menu_state, state, "and no state is spent");
    // Only what the shulker holds changes: the item, its count and its damage
    // stay as they were, so only a deep comparison can see the change.
    hub.guests.update(0, |g| {
        let stack = g.inventory[20].as_mut().expect("the shulker");
        stack.data_mut().container[3].1.count = 7;
    });
    hub.sync_player_state(0);
    let changed = slots_sent(&rx);
    assert_eq!(changed.len(), 1, "one changed slot, one packet");
    assert_eq!((changed[0].container, changed[0].slot), (0, 20));
    assert_eq!(changed[0].state, (state + 1) & 0x7FFF);
    let item = changed[0]
        .item
        .as_ref()
        .expect("the whole stack, its contents with it");
    assert_eq!(item.count, 1);
    let expected: Vec<(usize, i32)> = (0..27)
        .map(|slot| (slot, if slot == 3 { 7 } else { 100 + slot as i32 }))
        .collect();
    assert_eq!(
        shulker_contents(item).expect("the shulker's contents travel in the packet"),
        expected,
        "the contents the shulker holds now, the changed one among them"
    );
    hub.sync_player_state(0);
    assert!(slots_sent(&rx).is_empty(), "and only once");
}

/// An open container (`Slots::Ender`, window 3): `sync_containers` tells the
/// client every slot once, nothing while the menu is unchanged, and the one
/// slot that changed, with the menu's own state. A slot the menu has no record
/// of is a slot never sent, even when it holds nothing.
#[test]
fn an_open_container_syncs_the_slots_that_changed_and_no_others() {
    let (mut hub, rx) = hub_with_a_guest();
    let world = World::new(horizon_world::registry::BlockStateId(0), 0);
    hub.guests.update(0, |g| {
        g.ender_items[2] = Some(shulker(0));
        g.ender_items[5] = Some(ItemStack::new("minecraft:dirt", 3));
        g.menu = Some(ender_menu(3));
    });
    // No slot was sent yet: all 27 container slots and the player's 36 go out,
    // the empty ones as empty ones.
    hub.sync_containers(&world);
    let first = slots_sent(&rx);
    assert_eq!(first.len(), 27 + 36, "the client is told each slot once");
    assert_eq!(
        first.iter().map(|p| p.slot).collect::<Vec<_>>(),
        (0..27 + 36).collect::<Vec<i16>>(),
        "the menu's own slots, then the player's, in order"
    );
    assert!(first.iter().all(|p| p.container == 3), "the menu's window");
    assert_eq!(
        first
            .iter()
            .filter(|p| p.item.is_some())
            .map(|p| p.slot)
            .collect::<Vec<_>>(),
        [2, 5]
    );
    // A steady tick sends nothing: the copies of the slots match the menu.
    hub.sync_containers(&world);
    assert!(
        slots_sent(&rx).is_empty(),
        "an unchanged tick sends no slot"
    );
    // A change deep inside one container slot: one packet with that slot.
    let before = hub.guests[0].menu.as_ref().expect("the menu").state;
    hub.guests.update(0, |g| {
        let stack = g.ender_items[2].as_mut().expect("the shulker");
        stack.data_mut().container[0].1.count = 9;
    });
    hub.sync_containers(&world);
    let changed = slots_sent(&rx);
    assert_eq!(changed.len(), 1, "one changed slot, one packet");
    assert_eq!((changed[0].container, changed[0].slot), (3, 2));
    assert_eq!(
        changed[0].state,
        (before + 1) & 0x7FFF,
        "the menu's own state, one past the last sync"
    );
    let item = changed[0]
        .item
        .as_ref()
        .expect("the shulker goes out whole, its contents with it");
    let expected: Vec<(usize, i32)> = (0..27)
        .map(|slot| (slot, if slot == 0 { 9 } else { slot as i32 }))
        .collect();
    assert_eq!(
        shulker_contents(item).expect("the shulker's contents travel in the packet"),
        expected,
        "the contents it holds now, the changed one among them"
    );
    hub.sync_containers(&world);
    assert!(slots_sent(&rx).is_empty(), "and only once");
    // A slot with no record in `sent` is a slot never told, empty or not: the
    // client would keep its own contents there, so it goes out again.
    hub.guests.update(0, |g| {
        if let Some(m) = g.menu.as_mut() {
            m.sent.truncate(27);
        }
    });
    hub.sync_containers(&world);
    let resent = slots_sent(&rx);
    assert_eq!(resent.len(), 36, "the 36 player slots have no record");
    assert!(resent.iter().all(|p| p.item.is_none()), "and hold nothing");
}

/// `AbstractContainerMenu.broadcastChanges` ends with
/// `synchronizeCarriedToRemote`: the inventory menu's per-tick sync tells
/// the client a carried stack that changed outside any click answer,
/// once, and nothing while it stays as last sent.
#[test]
fn the_inventory_sync_tells_a_carried_stack_changed_outside_a_click() {
    let (mut hub, rx) = hub_with_a_guest();
    // A fresh guest carries nothing and was told nothing: no packet.
    hub.sync_player_state(0);
    assert!(cursor_sent(&rx).is_empty(), "nothing carried, nothing sent");
    // The server puts a stack on the cursor (no click involved).
    hub.guests
        .update(0, |g| g.carried = Some(ItemStack::new("minecraft:dirt", 3)));
    hub.sync_player_state(0);
    let sent = cursor_sent(&rx);
    assert_eq!(sent.len(), 1, "the new carried stack, once");
    assert_eq!(sent[0].item.as_ref().map(|item| item.count), Some(3));
    hub.sync_player_state(0);
    assert!(cursor_sent(&rx).is_empty(), "and only once");
    // It leaves the cursor again, again outside a click.
    hub.guests.update(0, |g| g.carried = None);
    hub.sync_player_state(0);
    let sent = cursor_sent(&rx);
    assert_eq!(sent.len(), 1, "the empty cursor, once");
    assert!(sent[0].item.is_none(), "and empty");
    hub.sync_player_state(0);
    assert!(cursor_sent(&rx).is_empty(), "and only once");
}

/// The open container's per-tick sync carries the same ending: a carried
/// stack changed outside a click answer reaches the client once.
#[test]
fn an_open_container_sync_tells_a_carried_stack_changed_outside_a_click() {
    let (mut hub, rx) = hub_with_a_guest();
    let world = World::new(horizon_world::registry::BlockStateId(0), 0);
    hub.guests.update(0, |g| g.menu = Some(ender_menu(3)));
    hub.sync_containers(&world);
    assert!(cursor_sent(&rx).is_empty(), "nothing carried, nothing sent");
    hub.guests
        .update(0, |g| g.carried = Some(ItemStack::new("minecraft:dirt", 5)));
    hub.sync_containers(&world);
    let sent = cursor_sent(&rx);
    assert_eq!(sent.len(), 1, "the new carried stack, once");
    assert_eq!(sent[0].item.as_ref().map(|item| item.count), Some(5));
    hub.sync_containers(&world);
    assert!(cursor_sent(&rx).is_empty(), "and only once");
    hub.guests.update(0, |g| g.carried = None);
    hub.sync_containers(&world);
    let sent = cursor_sent(&rx);
    assert_eq!(sent.len(), 1, "the empty cursor, once");
    assert!(sent[0].item.is_none(), "and empty");
}

/// A slot the click didn't touch but that changed before its answer (a block's
/// `setChanged` writing another slot) isn't recorded as sent by the answer:
/// `handleContainerClick` sets the remote copy of the claimed slots only, so the
/// next `broadcastChanges` sends it.
#[test]
fn a_slot_changed_beside_a_click_goes_out_with_the_next_sync() {
    let (mut hub, rx) = hub_with_a_guest();
    let world = World::new(horizon_world::registry::BlockStateId(0), 0);
    hub.guests.update(0, |g| {
        g.ender_items[0] = Some(ItemStack::new("minecraft:dirt", 1));
        g.menu = Some(ender_menu(3));
    });
    hub.sync_containers(&world);
    slots_sent(&rx);
    let conn = hub.guests[0].conn;
    let state = hub.guests[0].menu.as_ref().expect("the menu").state;
    // The click took slot 0's dirt; before its answer, slot 1 was filled beside it.
    hub.guests.update(0, |g| {
        g.ender_items[0] = None;
        g.carried = Some(ItemStack::new("minecraft:dirt", 1));
        g.ender_items[1] = Some(ItemStack::new("minecraft:stone", 1));
    });
    let click = play::ContainerClick {
        container: 3,
        state,
        slot: 0,
        button: 0,
        input: 0,
        changed: Vec::new(),
        carried: None,
    };
    hub.inventory_clicked(conn, &click, &world, &[0]);
    slots_sent(&rx);
    hub.sync_containers(&world);
    let next = slots_sent(&rx);
    assert_eq!(
        next.iter().map(|p| p.slot).collect::<Vec<_>>(),
        [1],
        "the slot filled beside the click, and only it"
    );
    assert!(next[0].item.is_some(), "with the stone it holds");
}

/// Every packet the guest was sent since the last drain, decoded.
fn packets_sent(rx: &std::sync::mpsc::Receiver<crate::lan::Out>) -> Vec<C> {
    let mut bodies = Vec::new();
    while let Ok(out) = rx.try_recv() {
        match out {
            crate::lan::Out::Packet(body) => bodies.push(body),
            crate::lan::Out::Packets(batch) => bodies.extend(batch),
            crate::lan::Out::Disconnect(_) => {}
        }
    }
    bodies
        .iter()
        .map(|body| {
            let mut reader = horizon_protocol::buf::Reader::new(body);
            let id = reader.varint().unwrap();
            C::decode(id, reader.rest()).unwrap()
        })
        .collect()
}

/// The `ContainerSetData` packets since the last drain, as
/// `(container, id, value)`.
fn data_slots_sent(rx: &std::sync::mpsc::Receiver<crate::lan::Out>) -> Vec<(i32, i16, i16)> {
    packets_sent(rx)
        .iter()
        .filter_map(|packet| match packet {
            C::ContainerSetData(data) => Some((data.container, data.id, data.value)),
            _ => None,
        })
        .collect()
}

/// A menu kind that collides with a mod menu type's id is the caller's to
/// settle, not the hub's: opened with `mod_type: None` it stays a stock menu
/// (no mod type, no `stillValid` ask, no mod data slots), and opened with
/// `Some(..)` the same kind carries its mod type, so its data slots are
/// sent at the type's declared count and its extra data goes first. The
/// leaked type is deliberately not registered: a lookup by `menu_kind`
/// would find nothing, so the `Some` half only passes through the explicit
/// parameter.
#[test]
fn an_explicit_mod_type_settles_a_colliding_menu_kind() {
    use crate::containers::{BlockEntity, ModBlockEntity, ModBlockEntityFields, ModMenuType};
    use horizon_core::nbt::Tag;
    let mut sync = SyncData::empty();
    sync.builtin.registries.insert(
        "minecraft:menu".to_string(),
        horizon_protocol::registry::Ids::from_names(vec!["minecraft:generic_9x1".to_string()]),
    );
    let (mut hub, rx) = hub_with_sync(sync);
    let pos = (0, 64, 0);
    let title = || Tag::String("test".into());
    let mut world = World::new(horizon_world::registry::BlockStateId(0), 0);
    world
        .block_entities
        .insert(pos, BlockEntity::Chest(vec![None; 9]));

    hub.open_container(
        1,
        "minecraft:generic_9x1",
        None,
        title(),
        pos,
        Slots::Block(pos),
        vec![None; 9],
        None,
    );
    let menu = hub.guests[0].menu.as_ref().expect("the stock menu");
    assert_eq!(&*menu.registry_id, "minecraft:generic_9x1");
    assert_eq!(menu.mod_type, None, "the explicit choice, not a lookup");
    assert!(!menu.asks_still_valid, "a stock menu never asks its parts");
    let stock_window = menu.window;
    packets_sent(&rx);
    hub.sync_containers(&world);
    assert!(
        data_slots_sent(&rx).is_empty(),
        "window {stock_window}: a stock menu sends no mod data slots"
    );

    let mod_type: &'static ModMenuType = Box::leak(Box::new(ModMenuType {
        id: "minecraft:generic_9x1",
        slots: 9,
        data_slots: 2,
        results: Vec::new(),
        inputs: Vec::new(),
        crafting: None,
        links: None,
        player_equipment: false,
    }));
    world.block_entities.insert(
        pos,
        BlockEntity::Mod(Box::new(ModBlockEntity::new(
            "test:machine".into(),
            ModBlockEntityFields {
                items: vec![None; 9],
                data: vec![7],
                ..Default::default()
            },
        ))),
    );
    hub.open_container(
        1,
        "minecraft:generic_9x1",
        Some(mod_type),
        title(),
        pos,
        Slots::Block(pos),
        vec![None; 9],
        Some(vec![9]),
    );
    let menu = hub.guests[0].menu.as_ref().expect("the mod menu");
    assert_eq!(menu.mod_type, Some(mod_type));
    let mod_window = menu.window;
    let opened = packets_sent(&rx);
    let extra_at = opened.iter().position(|packet| {
        matches!(packet, C::CustomPayload(p) if p.channel == horizon_protocol::menu_extra::CHANNEL)
    });
    let screen_at = opened
        .iter()
        .position(|packet| matches!(packet, C::OpenScreen(p) if p.container == mod_window));
    assert!(
        extra_at.is_some_and(|extra| screen_at.is_some_and(|screen| extra < screen)),
        "the mod menu's extra data precedes its screen: {opened:?}"
    );
    hub.sync_containers(&world);
    assert_eq!(
        data_slots_sent(&rx),
        [(mod_window, 0, 7), (mod_window, 1, 0)],
        "the entity's one data slot, padded to the type's two"
    );
}

/// The registered half of the collision above: with a mod menu type actually
/// registered under the opened kind — visible to a by-kind lookup — an
/// explicit `mod_type: None` still opens a stock menu. A hub that fell back
/// to `mod_menu_type(menu_kind)` would store the registered type here and
/// fail. The kind id is unique to this test, so registering it in the
/// process-wide table cannot collide with another test's menu kind.
#[test]
fn an_explicit_none_ignores_the_registered_type_for_its_kind() {
    use crate::containers::{BlockEntity, register_mod_menu_types};
    use horizon_core::nbt::Tag;
    const KIND: &str = "test:explicit_none_collision";
    let registered =
        register_mod_menu_types([(KIND.into(), 9, 2, Vec::new(), Vec::new(), None, None)]);
    assert!(
        registered || crate::containers::mod_menu_type(KIND).is_some(),
        "the colliding type must be registered (here or by an earlier call in this process)"
    );
    assert!(
        crate::containers::mod_menu_type(KIND).is_some(),
        "a lookup by menu_kind would find the registered type"
    );

    let mut sync = SyncData::empty();
    sync.builtin.registries.insert(
        "minecraft:menu".to_string(),
        horizon_protocol::registry::Ids::from_names(vec![KIND.to_string()]),
    );
    let (mut hub, _rx) = hub_with_sync(sync);
    let pos = (0, 64, 0);
    let mut world = World::new(horizon_world::registry::BlockStateId(0), 0);
    world
        .block_entities
        .insert(pos, BlockEntity::Chest(vec![None; 9]));
    hub.open_container(
        1,
        KIND,
        None,
        Tag::String("test".into()),
        pos,
        Slots::Block(pos),
        vec![None; 9],
        None,
    );
    let menu = hub.guests[0].menu.as_ref().expect("the stock menu");
    assert_eq!(&*menu.registry_id, KIND);
    assert_eq!(
        menu.mod_type, None,
        "the explicit None, not the registered type for this kind"
    );
    assert!(!menu.asks_still_valid, "a stock menu never asks its parts");
}

/// `handleContainerClick` acts on the player's current menu only: with the
/// ender chest open (window 3), a click naming the inventory (window 0)
/// changes nothing; with no menu open, the same click picks the stack up.
#[test]
fn an_inventory_click_behind_an_open_container_changes_nothing() {
    struct NoCatalog(crate::items::Items);
    impl crate::lan::menu::Rules for NoCatalog {
        fn items(&self) -> &crate::items::Items {
            &self.0
        }
        fn enchantments(&self) -> &crate::enchant::Enchantments {
            static ENCHANTMENTS: std::sync::LazyLock<crate::enchant::Enchantments> =
                std::sync::LazyLock::new(crate::enchant::tests::sample);
            &ENCHANTMENTS
        }
        fn max_stack(&self, _: &str) -> u32 {
            64
        }
    }
    let rules = NoCatalog(crate::items::Items::empty());
    let (mut hub, _rx) = hub_with_a_guest();
    let mut world = World::new(horizon_world::registry::BlockStateId(0), 0);
    let stone = ItemStack::new("minecraft:stone", 5);
    // Every slot the click could land on holds a stack, so any pickup shows.
    hub.guests.update(0, |g| {
        g.inventory
            .iter_mut()
            .for_each(|s| *s = Some(stone.clone()));
        g.ender_items
            .iter_mut()
            .for_each(|s| *s = Some(ItemStack::new("minecraft:dirt", 3)));
        g.menu = Some(ender_menu(3));
    });
    let (inventory, ender) = (
        hub.guests[0].inventory.clone(),
        hub.guests[0].ender_items.clone(),
    );
    // A pickup of the first hotbar slot (inventory menu slot 36).
    let click = play::ContainerClick {
        container: 0,
        state: 0,
        slot: 36,
        button: 0,
        input: 0,
        changed: Vec::new(),
        carried: None,
    };
    hub.container_click(1, &click, &mut world, &rules);
    assert_eq!(hub.guests[0].carried, None);
    assert_eq!(hub.guests[0].inventory, inventory);
    assert_eq!(hub.guests[0].ender_items, ender);
    hub.guests.update(0, |g| g.menu = None);
    hub.container_click(1, &click, &mut world, &rules);
    assert_eq!(hub.guests[0].inventory[0], None);
    assert_eq!(hub.guests[0].carried, Some(stone));
}

#[test]
fn open_container_rejects_clicks_after_ender_chest_block_entity_is_replaced() {
    let mut sync = SyncData::empty();
    sync.builtin.registries.insert(
        "minecraft:menu".into(),
        horizon_protocol::registry::Ids::from_names(vec!["minecraft:generic_9x3".into()]),
    );
    let (mut hub, _rx) = hub_with_sync(sync);
    let mut world = World::new(horizon_world::registry::BlockStateId(0), 0);
    let pos = (0, 64, 2);
    world
        .block_entities
        .insert(pos, crate::containers::BlockEntity::Chest(vec![None; 27]));
    let generation = world.block_entities.generation(&pos);
    assert!(generation.is_some());

    let conn = hub.guests[0].conn;
    hub.guests.update(0, |g| {
        g.position = [0.0, 64.0, 0.0];
    });
    hub.open_container(
        conn,
        "minecraft:generic_9x3",
        None,
        horizon_core::nbt::Tag::String("Ender Chest".into()),
        pos,
        Slots::Ender,
        vec![None; 27],
        None,
    );
    hub.set_menu_block_entity_generation(conn, generation);
    let menu = hub.guests[0].menu.as_ref().expect("opened ender menu");
    assert_eq!(menu.block_entity_generation, generation);
    assert!(
        menu.still_valid(&hub.loop_context, &world, &hub.guests[0]),
        "untouched physical ender chest stays valid"
    );
    let click = play::ContainerClick {
        container: menu.window,
        state: menu.state,
        slot: 0,
        button: 0,
        input: 0,
        changed: Vec::new(),
        carried: None,
    };
    assert!(
        hub.prepare_click(conn, &click, &world).is_some(),
        "untouched physical ender chest accepts clicks"
    );

    // Removing the block entity invalidates the menu.
    world.block_entities.remove(&pos);
    assert!(
        !hub.guests[0].menu.as_ref().unwrap().still_valid(
            &hub.loop_context,
            &world,
            &hub.guests[0]
        ),
        "broken physical ender chest closes the menu"
    );

    // Placing a new ender chest block entity at the same position has a new
    // generation, so the menu opened against the old instance stays invalid.
    world
        .block_entities
        .insert(pos, crate::containers::BlockEntity::Chest(vec![None; 27]));
    assert_ne!(world.block_entities.generation(&pos), generation);
    assert!(
        !hub.guests[0].menu.as_ref().unwrap().still_valid(
            &hub.loop_context,
            &world,
            &hub.guests[0]
        ),
        "replaced physical ender chest closes the menu"
    );
    assert!(
        hub.prepare_click(conn, &click, &world).is_none(),
        "replaced physical ender chest rejects clicks"
    );

    // A non-physical ender chest menu (no position) stays valid.
    let virtual_menu = ender_menu(4);
    assert!(virtual_menu.still_valid(&hub.loop_context, &world, &hub.guests[0]));
}

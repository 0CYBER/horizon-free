use super::*;
use crate::game::minecarts::{CartKind, Minecart};
use crate::game::native_guest_turn_tests::with_guests;
use horizon_client::lan::playerdata;
use horizon_core::provenance::{
    Actor, Cause, Held, Loaded, Location, MintSource, Minted, Origin, Query, StackId, Transaction,
};

#[test]
#[ignore = "daily"]
fn provenance_quarantine_chest_blocks_held_pickup_collect_and_drag() {
    with_guests(|game| {
        game.build_registries();
        game.set_allow_commands(true);
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        game.block_ticks
            .add_empty_chunk(horizon_core::position::BlockPos::new(0, 0, 0).chunk())
            .unwrap();
        assert!(game.run_command("setblock 4 64 5 chest"));

        let dir = tempfile::tempdir().unwrap();
        let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
            "[antidupe]\nenabled=true\nmode='quarantine'\nlog=''",
            dir.path(),
        ) else {
            panic!("expected quarantine ledger")
        };
        let key = (4, 64, 5);
        let mut held = ItemStack::new("minecraft:diamond", 4);
        held.stack_id = StackId::from_raw(sink.reserve(1).start);
        sink.minted(&Minted {
            tick: 0,
            id: held.stack_id,
            item: held.item.clone(),
            count: held.count,
            actor: Actor::Server,
            source: MintSource::Command,
            at: Location::Block {
                dim: 0,
                pos: [4, 64, 5],
                slot: 3,
            },
        });
        assert!(
            sink.query_as(0, &Query::Quarantine(held.stack_id), 1, Actor::Server)
                .lines[0]
                .ends_with("held.")
        );
        let mut slots = vec![None; 27];
        slots[3] = Some(held.clone());
        game.world
            .block_entities
            .insert(key, BlockEntity::Chest(slots.clone()));
        let host = &mut game.lan.as_mut().unwrap().hub;
        host.set_provenance(Some(sink.clone()));
        let window = host
            .open_menu_window(
                12,
                "minecraft:generic_9x3",
                None,
                horizon_core::nbt::Tag::String("test".into()),
                Some(key),
                horizon_client::lan::menu::Slots::Block(key),
                slots,
                None,
            )
            .unwrap();
        let chest = |game: &Game<'_>| {
            let BlockEntity::Chest(items) = &game.world.block_entities[&key] else {
                panic!("expected chest")
            };
            items[3].clone()
        };
        let cursor = |game: &Game<'_>| {
            game.lan
                .as_ref()
                .unwrap()
                .hub
                .guest(12)
                .unwrap()
                .carried
                .clone()
        };
        let packet = |game: &mut Game<'_>, slot, button, input| {
            game.lan_guest_packet(
                12,
                play::Serverbound::ContainerClick(play::ContainerClick {
                    container: window,
                    state: 0,
                    slot,
                    button,
                    input,
                    changed: vec![],
                    carried: None,
                }),
            );
        };
        let click = |game: &mut Game<'_>, slot, input| packet(game, slot, 0, input);
        click(game, 3, 0);
        assert!(cursor(game).is_none());
        assert_eq!(chest(game).unwrap().stack_id.raw(), held.stack_id.raw());

        game.lan.as_mut().unwrap().hub.update_guest(12, |guest| {
            guest.carried = Some(ItemStack::new("minecraft:diamond", 8));
        });
        packet(game, -999, 0, 5);
        packet(game, 3, 1, 5);
        packet(game, 4, 1, 5);
        let window_state = |game: &Game<'_>| {
            let menu = game
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guest(12)
                .unwrap()
                .menu
                .as_ref()
                .unwrap();
            (
                menu.state,
                menu.drag.as_ref().map(|(_, slots)| slots.clone()),
            )
        };
        let (state, destinations) = window_state(game);
        assert_eq!(destinations, Some(vec![3, 4]));
        packet(game, -999, 2, 5);
        assert_eq!(window_state(game), ((state + 1) & 0x7fff, None));
        assert_eq!(cursor(game).unwrap().count, 8);
        assert_eq!(chest(game).unwrap().stack_id.raw(), held.stack_id.raw());
        assert_eq!(chest(game).unwrap().count, 4);
        let BlockEntity::Chest(items) = &game.world.block_entities[&key] else {
            panic!("expected chest")
        };
        assert!(items[4].is_none());

        game.lan.as_mut().unwrap().hub.update_guest(12, |guest| {
            guest.carried = Some(ItemStack::new("minecraft:diamond", 1));
        });
        click(game, 0, 6);
        assert_eq!(cursor(game).unwrap().count, 1);
        assert_eq!(chest(game).unwrap().stack_id.raw(), held.stack_id.raw());
        assert!(
            sink.query_as(0, &Query::Release(held.stack_id), 2, Actor::Server)
                .lines[0]
                .ends_with("released.")
        );
        game.lan.as_mut().unwrap().hub.drain_provenance_alerts();
        click(game, 0, 6);
        assert_eq!(cursor(game).unwrap().count, 5);
        assert!(chest(game).is_none());

        // The cursor can already hold the ID when standing changes.
        assert!(
            sink.query_as(0, &Query::Quarantine(held.stack_id), 3, Actor::Server)
                .lines[0]
                .ends_with("held.")
        );
        let host = &mut game.lan.as_mut().unwrap().hub;
        host.drain_provenance_alerts();
        host.update_guest(12, |guest| {
            guest.carried = Some(held.clone());
            guest
                .inventory
                .fill(Some(ItemStack::new("minecraft:stone", 64)));
            guest.inventory[0] = Some(ItemStack::new("minecraft:diamond", 60));
        });
        game.lan_guest_packet(
            12,
            play::Serverbound::ContainerClose(play::ContainerClose { container: window }),
        );
        assert!(
            game.lan
                .as_ref()
                .unwrap()
                .hub
                .guest(12)
                .unwrap()
                .menu
                .is_none()
        );
        assert_eq!(cursor(game).unwrap().stack_id.raw(), held.stack_id.raw());
        assert!(game.dropped.is_empty());

        game.guest_disconnected(12);
        assert!(game.dropped.is_empty());
        let host = &mut game.lan.as_mut().unwrap().hub;
        playerdata::directory(dir.path());
        assert!(playerdata::save_disk(
            host.guest(12).unwrap(),
            dir.path(),
            true
        ));
        host.update_guest(12, |guest| {
            guest.carried = None;
            assert!(playerdata::load_disk(
                guest,
                dir.path(),
                &Default::default(),
                true
            ));
            assert_eq!(
                guest.carried.as_ref().unwrap().stack_id.raw(),
                held.stack_id.raw()
            );
            guest.inventory[1] = None;
        });
        game.guest_carried_back(0);
        let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
        assert!(guest.carried.is_none());
        assert_eq!(guest.inventory[0].as_ref().unwrap().count, 60);
        assert_eq!(
            guest.inventory[1].as_ref().unwrap().stack_id.raw(),
            held.stack_id.raw()
        );
        assert!(game.dropped.is_empty());
    });
}

#[test]
#[ignore = "daily"]
fn provenance_quarantine_refuses_bundle_clicks_that_change_a_held_stack() {
    with_guests(|game| {
        game.build_registries();
        let dir = tempfile::tempdir().unwrap();
        let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
            "[antidupe]\nenabled=true\nmode='quarantine'\nlog=''",
            dir.path(),
        ) else {
            panic!("expected quarantine ledger")
        };
        let tracked = |item: &str, slot| {
            let mut stack = ItemStack::new(item, 1);
            stack.stack_id = StackId::from_raw(sink.reserve(1).start);
            sink.minted(&Minted {
                tick: 0,
                id: stack.stack_id,
                item: stack.item.clone(),
                count: 1,
                actor: Actor::Server,
                source: MintSource::Command,
                at: Location::PlayerSlot { player: 12, slot },
            });
            stack
        };
        let sword = tracked("minecraft:netherite_sword", 0);
        let totem = tracked("minecraft:totem_of_undying", 1);
        let mut bundle = ItemStack::new("minecraft:bundle", 1);
        bundle.data_mut().bundle_contents.push(sword.clone());
        for id in [sword.stack_id, totem.stack_id] {
            assert!(
                sink.query_as(0, &Query::Quarantine(id), 1, Actor::Server)
                    .lines[0]
                    .ends_with("held.")
            );
        }
        let host = &mut game.lan.as_mut().unwrap().hub;
        host.set_provenance(Some(sink.clone()));
        host.drain_provenance_alerts();
        host.update_guest(12, |guest| {
            guest.inventory[0] = Some(bundle.clone());
            guest.inventory[1] = Some(totem.clone());
            guest.inventory[2] = Some(ItemStack::new("minecraft:bundle", 1));
        });
        let set_cursor = |game: &mut Game<'_>, stack: Option<ItemStack>| {
            let host = &mut game.lan.as_mut().unwrap().hub;
            host.update_guest(12, |guest| guest.carried = stack);
        };
        // The hotbar is the inventory window's slots 36 to 44.
        let click = |game: &mut Game<'_>, slot, button| {
            game.lan_guest_packet(
                12,
                play::Serverbound::ContainerClick(play::ContainerClick {
                    container: 0,
                    state: 0,
                    slot,
                    button,
                    input: 0,
                    changed: vec![],
                    carried: None,
                }),
            );
        };
        let inside = |stack: &Option<ItemStack>| -> Vec<(String, u64)> {
            let data = stack.as_ref().and_then(|stack| stack.data());
            data.map_or(Vec::new(), |data| {
                data.bundle_contents
                    .iter()
                    .map(|stack| (stack.item.to_string(), stack.stack_id.raw()))
                    .collect()
            })
        };
        let sword_inside = vec![(sword.item.to_string(), sword.stack_id.raw())];
        let carried = |game: &Game<'_>| {
            let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
            guest.carried.clone()
        };
        let hotbar = |game: &Game<'_>, slot: usize| {
            let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
            guest.inventory[slot].clone()
        };

        // A right click on the bundle takes nothing out of it.
        click(game, 36, 1);
        assert!(carried(game).is_none());
        assert_eq!(inside(&hotbar(game, 0)), sword_inside);

        // Another stack clicked onto the bundle does not go in.
        set_cursor(game, Some(ItemStack::new("minecraft:stone", 3)));
        click(game, 36, 0);
        assert_eq!(carried(game).as_ref().unwrap().count, 3);
        assert_eq!(inside(&hotbar(game, 0)), sword_inside);

        // A carried bundle does not take a held stack in.
        set_cursor(game, None);
        click(game, 38, 0);
        assert_eq!(&*carried(game).as_ref().unwrap().item, "minecraft:bundle");
        click(game, 37, 0);
        assert!(inside(&carried(game)).is_empty());
        assert_eq!(
            hotbar(game, 1).as_ref().unwrap().stack_id.raw(),
            totem.stack_id.raw()
        );
        click(game, 38, 0);
        assert!(carried(game).is_none());

        // The bundle itself still goes to the cursor, where nothing leaves it either.
        click(game, 36, 0);
        assert_eq!(inside(&carried(game)), sword_inside);
        click(game, 39, 1);
        assert_eq!(inside(&carried(game)), sword_inside);
        assert!(hotbar(game, 3).is_none());
        click(game, 36, 0);
        assert!(carried(game).is_none());
        assert_eq!(inside(&hotbar(game, 0)), sword_inside);

        // Released, the same right click takes the sword out.
        for id in [sword.stack_id, totem.stack_id] {
            assert!(
                sink.query_as(0, &Query::Release(id), 2, Actor::Server)
                    .lines[0]
                    .ends_with("released.")
            );
        }
        game.lan.as_mut().unwrap().hub.drain_provenance_alerts();
        click(game, 36, 1);
        assert_eq!(
            carried(game).as_ref().unwrap().stack_id.raw(),
            sword.stack_id.raw()
        );
        assert!(inside(&hotbar(game, 0)).is_empty());
    });
}

#[test]
#[ignore = "daily"]
fn provenance_quarantine_keeps_a_held_cursor_on_a_shift_click_outside() {
    with_guests(|game| {
        game.build_registries();
        let dir = tempfile::tempdir().unwrap();
        let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
            "[antidupe]\nenabled=true\nmode='quarantine'\nlog=''",
            dir.path(),
        ) else {
            panic!("expected quarantine ledger")
        };
        let mut held = ItemStack::new("minecraft:netherite_sword", 1);
        held.stack_id = StackId::from_raw(sink.reserve(1).start);
        sink.minted(&Minted {
            tick: 0,
            id: held.stack_id,
            item: held.item.clone(),
            count: 1,
            actor: Actor::Server,
            source: MintSource::Command,
            at: Location::PlayerSlot {
                player: 12,
                slot: 0,
            },
        });
        assert!(
            sink.query_as(0, &Query::Quarantine(held.stack_id), 1, Actor::Server)
                .lines[0]
                .ends_with("held.")
        );
        let host = &mut game.lan.as_mut().unwrap().hub;
        host.set_provenance(Some(sink.clone()));
        host.drain_provenance_alerts();
        host.update_guest(12, |guest| guest.carried = Some(held.clone()));
        let shift_click_outside = |game: &mut Game<'_>, button| {
            game.lan_guest_packet(
                12,
                play::Serverbound::ContainerClick(play::ContainerClick {
                    container: 0,
                    state: 0,
                    slot: -999,
                    button,
                    input: 1,
                    changed: vec![],
                    carried: None,
                }),
            );
            let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
            guest.carried.as_ref().map(|stack| stack.stack_id.raw())
        };
        for button in [0, 1] {
            assert_eq!(shift_click_outside(game, button), Some(held.stack_id.raw()));
            assert!(game.dropped.is_empty());
        }

        assert!(
            sink.query_as(0, &Query::Release(held.stack_id), 2, Actor::Server)
                .lines[0]
                .ends_with("released.")
        );
        game.lan.as_mut().unwrap().hub.drain_provenance_alerts();
        assert_eq!(shift_click_outside(game, 1), None);
        assert_eq!(game.dropped.len(), 1);
        assert_eq!(game.dropped[0].stack.stack_id.raw(), held.stack_id.raw());
    });
}

#[test]
#[ignore = "daily"]
fn provenance_quarantine_refuses_clicks_that_split_or_merge_a_held_stack() {
    with_guests(|game| {
        game.build_registries();
        let dir = tempfile::tempdir().unwrap();
        let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
            "[antidupe]\nenabled=true\ntrack='all'\nmode='quarantine'\nlog=''",
            dir.path(),
        ) else {
            panic!("expected quarantine ledger")
        };
        let mut held = ItemStack::new("minecraft:diamond", 8);
        held.stack_id = StackId::from_raw(sink.reserve(1).start);
        sink.minted(&Minted {
            tick: 0,
            id: held.stack_id,
            item: held.item.clone(),
            count: held.count,
            actor: Actor::Server,
            source: MintSource::Command,
            at: Location::PlayerSlot {
                player: 12,
                slot: 0,
            },
        });
        assert!(
            sink.query_as(0, &Query::Quarantine(held.stack_id), 1, Actor::Server)
                .lines[0]
                .ends_with("held.")
        );
        let host = &mut game.lan.as_mut().unwrap().hub;
        host.set_provenance(Some(sink.clone()));
        host.drain_provenance_alerts();
        host.update_guest(12, |guest| {
            guest.inventory[0] = Some(held.clone());
            // The first slot a quick move from the hotbar fills.
            guest.inventory[9] = Some(ItemStack::new("minecraft:diamond", 4));
        });
        let click = |game: &mut Game<'_>, slot, button, input| {
            game.lan_guest_packet(
                12,
                play::Serverbound::ContainerClick(play::ContainerClick {
                    container: 0,
                    state: 0,
                    slot,
                    button,
                    input,
                    changed: vec![],
                    carried: None,
                }),
            );
        };
        // A stack's count, and its ID when it is the held one's.
        let seen = |stack: &Option<ItemStack>| {
            stack
                .as_ref()
                .map(|stack| (stack.count, stack.stack_id.raw() == held.stack_id.raw()))
        };
        let state = |game: &Game<'_>| {
            let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
            (
                seen(&guest.inventory[0]),
                seen(&guest.inventory[1]),
                seen(&guest.inventory[9]),
                seen(&guest.carried),
            )
        };
        let whole = Some((8, true));
        let loose = Some((4, false));

        // A right click takes no half of it.
        click(game, 36, 1, 0);
        assert_eq!(state(game), (whole, None, loose, None));
        // A quick move does not pour it into the loose stack.
        click(game, 36, 0, 1);
        assert_eq!(state(game), (whole, None, loose, None));
        // On the cursor it stays whole: a right click puts no single item down.
        click(game, 36, 0, 0);
        assert_eq!(state(game), (None, None, loose, whole));
        click(game, 37, 1, 0);
        assert_eq!(state(game), (None, None, loose, whole));
        click(game, 37, 0, 0);
        assert_eq!(state(game), (None, whole, loose, None));

        assert!(
            sink.query_as(0, &Query::Release(held.stack_id), 2, Actor::Server)
                .lines[0]
                .ends_with("released.")
        );
        game.lan.as_mut().unwrap().hub.drain_provenance_alerts();
        click(game, 37, 1, 0);
        let (_, slot, _, cursor) = state(game);
        assert_eq!(slot.unwrap().0 + cursor.unwrap().0, 8);
        assert_eq!(cursor.unwrap().0, 4);
    });
}

/// The vanilla loot tables as a world loads them, and one that always rolls a stack the
/// ledger tracks; a ledger in `mode` with `track = 'valuables'`, as the live server's; guest
/// 12 loaded. The ledger's folder lives as long as the returned guard.
fn vehicle_game(
    game: &mut Game<'_>,
    mode: &str,
) -> (
    tempfile::TempDir,
    std::sync::Arc<dyn horizon_core::provenance::Sink>,
) {
    vehicle_game_tracking(game, mode, "valuables")
}

/// `vehicle_game` with the ledger's `track` setting.
fn vehicle_game_tracking(
    game: &mut Game<'_>,
    mode: &str,
    track: &str,
) -> (
    tempfile::TempDir,
    std::sync::Arc<dyn horizon_core::provenance::Sink>,
) {
    game.build_registries();
    game.world.chunks.insert(
        (0, 0),
        std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
    );
    let pickaxe = serde_json::json!({"pools": [{"rolls": 1, "entries": [
        {"type": "minecraft:item", "name": "minecraft:diamond_pickaxe"}
    ]}]});
    let files = [(
        "loot_table/test:pickaxe".to_owned(),
        vec![serde_json::to_vec(&pickaxe).unwrap()],
    )];
    let loot = horizon_world::loot::LootData::load(
        &game.options.resources,
        &horizon_world::loot::PackOverlay {
            files: &files,
            ..horizon_world::loot::PackOverlay::NONE
        },
        game.res.item_defaults(),
    )
    .unwrap();
    assert!(loot.has_table("minecraft:chests/abandoned_mineshaft"));
    game.server_loot.set(Some(std::sync::Arc::new(loot)));
    let dir = tempfile::tempdir().unwrap();
    let sink = install_ledger(game, dir.path(), mode, track);
    let hub = &mut game.lan.as_mut().unwrap().hub;
    hub.update_guest(12, |guest| {
        guest.loaded = true;
        guest.loading = false;
        guest.load_timeout = 0;
    })
    .unwrap();
    (dir, sink)
}

/// Opens the ledger in `dir` and gives it to the host.
fn install_ledger(
    game: &mut Game<'_>,
    dir: &std::path::Path,
    mode: &str,
    track: &str,
) -> std::sync::Arc<dyn horizon_core::provenance::Sink> {
    let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
        &format!("[antidupe]\nenabled=true\nmode='{mode}'\ntrack='{track}'\nlog=''"),
        dir,
    ) else {
        panic!("expected a {mode} ledger")
    };
    let hub = &mut game.lan.as_mut().unwrap().hub;
    hub.set_provenance(Some(sink.clone()));
    sink
}

fn vehicle_key(id: u32) -> (i32, i32, i32) {
    (i32::MAX - 15, crate::game::minecarts::CART_KEY_Y, id as i32)
}

/// Vehicles as the world leaves them: a mineshaft chest minecart with its loot not yet
/// rolled, a chest minecart whose loot is a tracked diamond pickaxe, a hopper minecart and a
/// chest boat. Their IDs, in that order.
fn place_vehicles(game: &mut Game<'_>) -> [u32; 4] {
    use crate::game::boats::Boat;
    use horizon_client::save::PendingContainerLoot;
    use horizon_core::{geometry::Vec3, nbt::Tag};
    let at = Vec3::new(0.5, 64.0, 0.5);
    let stack = |item: &str, count| Some(ItemStack::new(item, count));
    let next = |game: &mut Game<'_>| {
        game.next_entity += 1;
        game.next_entity
    };
    let loot = |table: &str, seed| PendingContainerLoot {
        table: Tag::String(table.into()),
        seed: Some(Tag::Long(seed)),
    };
    let mineshaft = next(game);
    let mut cart = Minecart::new(mineshaft, CartKind::Chest, at);
    cart.loot = Some(loot("minecraft:chests/abandoned_mineshaft", 19629));
    game.carts.push(cart);
    let tracked = next(game);
    let mut cart = Minecart::new(tracked, CartKind::Chest, at);
    cart.loot = Some(loot("test:pickaxe", 1));
    game.carts.push(cart);
    let hopper = next(game);
    let mut cart = Minecart::new(hopper, CartKind::Hopper, at);
    cart.items[0] = stack("minecraft:torch", 1);
    cart.items[2] = stack("minecraft:torch", 13);
    game.carts.push(cart);
    let chest_boat = next(game);
    let mut boat = Boat::new(chest_boat, "oak".into(), at, 0.0).with_chest();
    boat.items[0] = stack("minecraft:melon_seeds", 1);
    boat.items[5] = stack("minecraft:melon_seeds", 2);
    game.boats.push(boat);
    [mineshaft, tracked, hopper, chest_boat]
}

/// Guest 12 uses vehicle `id`, and its turn hands the container over
/// (`lan_open_container`): the menu's window and the first slot that holds a stack.
fn open_vehicle(game: &mut Game<'_>, id: u32) -> (i32, i16) {
    let key = vehicle_key(id);
    let opened = game
        .as_guest(12, |g| {
            if let Some(i) = g.carts.iter().position(|c| c.id == id) {
                g.open_cart_container(i);
            } else {
                let i = g.boats.iter().position(|b| b.id == id).unwrap();
                g.open_chest_boat_container(i);
            }
            g.container.take()
        })
        .unwrap();
    assert_eq!(opened, Some(key));
    assert!(
        game.lan_open_container(12, key),
        "vehicle {id} opened no menu"
    );
    let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
    let window = guest.menu.as_ref().unwrap().window;
    let Some(BlockEntity::Chest(items)) = game.world.block_entities.get(&key) else {
        panic!("vehicle {id} has no open container")
    };
    let first = items
        .iter()
        .position(Option::is_some)
        .unwrap_or_else(|| panic!("vehicle {id} holds nothing"));
    (window, first as i16)
}

fn click_vehicle(game: &mut Game<'_>, window: i32, slot: i16, input: i32) {
    game.lan_guest_packet(
        12,
        play::Serverbound::ContainerClick(play::ContainerClick {
            container: window,
            state: 0,
            slot,
            button: 0,
            input,
            changed: vec![],
            carried: None,
        }),
    );
}

fn guest_carried(game: &Game<'_>) -> Option<ItemStack> {
    let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
    guest.carried.clone()
}

/// How many of each item the open container of vehicle `id` holds.
fn vehicle_totals(game: &Game<'_>, id: u32) -> std::collections::BTreeMap<String, u32> {
    let Some(BlockEntity::Chest(items)) = game.world.block_entities.get(&vehicle_key(id)) else {
        panic!("vehicle {id} has no open container")
    };
    let mut totals = std::collections::BTreeMap::new();
    for stack in items.iter().flatten() {
        *totals.entry(stack.item.to_string()).or_default() += stack.count;
    }
    totals
}

/// Each vehicle's first stack taken, the rest of its item collected with a double click,
/// and the menu closed. Returns how many of each item left the vehicles, and the pickaxe.
fn empty_vehicles(game: &mut Game<'_>) -> (std::collections::BTreeMap<String, u32>, ItemStack) {
    let vehicles = place_vehicles(game);
    let mut taken = std::collections::BTreeMap::<String, u32>::new();
    let mut pickaxe = None;
    for id in vehicles {
        let (window, slot) = open_vehicle(game, id);
        let held = vehicle_totals(game, id);
        click_vehicle(game, window, slot, 0);
        let first =
            guest_carried(game).unwrap_or_else(|| panic!("vehicle {id}: the click took nothing"));
        if id == vehicles[1] {
            assert!(first.stack_id.is_tracked(), "{first:?}");
            pickaxe = Some(first);
        }
        // The double click also collects what the guest's inventory holds of the item.
        click_vehicle(game, window, slot, 6);
        if id == vehicles[2] {
            // The hopper minecart's second torch stack leaves its slot.
            let Some(BlockEntity::Chest(items)) = game.world.block_entities.get(&vehicle_key(id))
            else {
                panic!("the hopper minecart's container closed")
            };
            assert!(items[2].is_none(), "{items:?}");
        }
        assert!(guest_carried(game).is_some());
        let left = vehicle_totals(game, id);
        for (item, count) in held {
            let gone = count - left.get(&item).copied().unwrap_or(0);
            if gone > 0 {
                *taken.entry(item).or_default() += gone;
            }
        }
        game.guest_close_menus_and_tell(12);
    }
    (taken, pickaxe.unwrap())
}

fn antidupe_status(sink: &dyn horizon_core::provenance::Sink) -> Vec<String> {
    sink.query_as(0, &Query::Status, 1, Actor::Server).lines
}

/// A vehicle's container slots are in a click's before and after, under the UUID the entity
/// census files them by: emptying a mineshaft chest minecart whose loot its first open rolls,
/// a cart whose loot is a tracked stack, a hopper minecart and a chest boat moves items and
/// raises no alert.
#[test]
#[ignore = "daily"]
fn provenance_vehicle_container_clicks_gain_nothing() {
    with_guests(|game| {
        let (_dir, sink) = vehicle_game(game, "alert");
        empty_vehicles(game);
        let mut alerts = Vec::new();
        sink.alerts(&mut alerts);
        assert!(alerts.is_empty(), "{alerts:#?}");
        let status = antidupe_status(&*sink);
        assert!(
            status.iter().any(|l| l == "would quarantine 0"),
            "{status:?}"
        );
    });
}

/// The same vehicles emptied under quarantine: nothing is held or alerted, the guest keeps
/// what it took, and the pickaxe its loot minted at the cart's block position stays in the
/// ledger's custody under its ID, although the click sees it under the cart's UUID.
#[test]
#[ignore = "daily"]
fn provenance_vehicle_container_clicks_hold_nothing_in_quarantine() {
    with_guests(|game| {
        let (_dir, sink) = vehicle_game(game, "quarantine");
        let (taken, pickaxe) = empty_vehicles(game);
        let mut alerts = Vec::new();
        sink.alerts(&mut alerts);
        assert!(alerts.is_empty(), "{alerts:#?}");
        let status = antidupe_status(&*sink);
        assert!(status.iter().any(|l| l == "quarantined 0"), "{status:?}");
        assert!(status[0].contains(" missing=0 "), "{status:?}");
        let hub = &game.lan.as_ref().unwrap().hub;
        assert!(!hub.provenance_host().unwrap().held_items());
        let guest = hub.guest(12).unwrap();
        assert!(guest.carried.is_none());
        let mut held = std::collections::BTreeMap::<String, u32>::new();
        for stack in guest.inventory.iter().flatten() {
            *held.entry(stack.item.to_string()).or_default() += stack.count;
        }
        assert_eq!(held, taken);
        assert!(
            guest
                .inventory
                .iter()
                .flatten()
                .any(|stack| stack.stack_id.same_id(pickaxe.stack_id)),
            "the pickaxe left with another ID: {:?}",
            guest.inventory
        );
        let trace = sink.query_as(0, &Query::Trace(pickaxe.stack_id), 1, Actor::Server);
        assert!(
            trace
                .lines
                .iter()
                .any(|l| l.contains(" home=PlayerSlot(12, ")
                    && l.contains(" missing=None ")
                    && l.ends_with("mint_source=Some(LootChest)")),
            "{:#?}",
            trace.lines
        );
    });
}

/// A mod whose `item_stacked_on_other` copies the clicked stack onto an empty cursor and
/// leaves the slot as it was: a click that duplicates.
struct CopyClicked;
#[mod_api::__subscriptions]
impl mod_api::Hooks for CopyClicked {
    fn item_stacked_on_other(
        &self,
        _: &dyn mod_api::LoopContext,
        event: &mut mod_api::ItemStackedOnOtherEvent<'_, '_>,
    ) -> mod_api::Flow {
        if event.event.carried.get().is_some() {
            return mod_api::Flow::Continue;
        }
        let Some(stack) = event.event.clicked.item() else {
            return mod_api::Flow::Continue;
        };
        event.event.carried.set(Some(stack));
        event.event.cancellation_result = true;
        mod_api::Flow::Cancel
    }
}

/// With the vehicle's slots observed, a click that duplicates a stack out of a chest
/// minecart is still seen: the cart keeps its torches, the cursor has a copy.
#[test]
#[ignore = "daily"]
fn provenance_a_duplicating_vehicle_click_raises_count_inflation() {
    crate::entry::install_client_hooks();
    with_guests(|game| {
        let (_dir, sink) = vehicle_game(game, "alert");
        game.next_entity += 1;
        let id = game.next_entity;
        let mut cart = Minecart::new(
            id,
            CartKind::Chest,
            horizon_core::geometry::Vec3::new(0.5, 64.0, 0.5),
        );
        cart.items[0] = Some(ItemStack::new("minecraft:torch", 5));
        game.carts.push(cart);
        let (window, slot) = open_vehicle(game, id);
        let mods = vec![mod_api::ModEntry::new(
            "copy_clicked",
            Box::new(CopyClicked),
        )];
        mod_platform::testing::with_mods(mods.into(), || {
            click_vehicle(game, window, slot, 0);
        });
        assert_eq!(guest_carried(game).map(|s| s.count), Some(5));
        let Some(BlockEntity::Chest(items)) = game.world.block_entities.get(&vehicle_key(id))
        else {
            panic!("the cart's container closed")
        };
        assert_eq!(items[0].as_ref().map(|s| s.count), Some(5));
        let mut alerts = Vec::new();
        sink.alerts(&mut alerts);
        let inflation: Vec<_> = alerts
            .iter()
            .filter(|a| matches!(a.kind, horizon_core::provenance::AlertKind::CountInflation))
            .map(|a| (a.item.to_string(), a.detail.clone()))
            .collect();
        let cause = format!("Click {{ menu: {window}, mode: 0 }}");
        assert!(
            matches!(
                inflation.as_slice(),
                [(item, detail)] if item == "minecraft:torch"
                    && detail.contains(&cause)
                    && detail.ends_with("gained 5")
            ),
            "{alerts:#?}"
        );
    });
}

/// Creating a new map record is not a license to copy the physical stack. The click's
/// actual before/after ledger views must still detect a listener that leaves it behind.
#[test]
#[ignore = "daily"]
fn provenance_a_guest_map_handout_cannot_hide_a_duplicating_click() {
    crate::entry::install_client_hooks();
    with_guests(|game| {
        let (_dir, sink) = vehicle_game_tracking(game, "alert", "all");
        let source = game.new_map_id(crate::game::maps::MapData::fresh(
            0.0,
            0.0,
            0,
            "minecraft:overworld",
        ));
        let mut preview = ItemStack::new("minecraft:filled_map", 1);
        preview.data_mut().map_id = Some(source);
        preview.data_mut().map_post_processing = Some(1);
        game.next_entity += 1;
        let id = game.next_entity;
        let mut cart = Minecart::new(
            id,
            CartKind::Chest,
            horizon_core::geometry::Vec3::new(0.5, 64.0, 0.5),
        );
        cart.items[0] = Some(preview);
        game.carts.push(cart);
        let (window, slot) = open_vehicle(game, id);
        let mods = vec![mod_api::ModEntry::new("copy_map", Box::new(CopyClicked))];
        mod_platform::testing::with_mods(mods.into(), || {
            click_vehicle(game, window, slot, 0);
        });
        let carried = guest_carried(game).unwrap();
        assert_eq!(carried.data().and_then(|d| d.map_id), Some(source + 1));
        assert_eq!(game.with_map(source + 1, |m| m.scale), Some(1));
        let Some(BlockEntity::Chest(items)) = game.world.block_entities.get(&vehicle_key(id))
        else {
            panic!("the cart's container closed")
        };
        assert_eq!(
            items[0].as_ref().unwrap().data().unwrap().map_id,
            Some(source)
        );
        let mut alerts = Vec::new();
        sink.alerts(&mut alerts);
        assert!(
            alerts.iter().any(|a| {
                matches!(a.kind, horizon_core::provenance::AlertKind::CountInflation)
                    && a.item.as_ref() == "minecraft:filled_map"
                    && a.detail.ends_with("gained 1")
            }),
            "{alerts:#?}"
        );
    });
}

/// A tracked stack a guest puts in a chest or hopper minecart, which a hopper under the cart
/// takes out before an entity census sees it there, moves with the hopper's take: the hopper
/// is its home, and a copy seen later in another chunk collides with it.
#[test]
#[ignore = "daily"]
fn provenance_a_hopper_take_from_a_vehicle_moves_a_deposited_stack() {
    use horizon_client::save::PendingContainerLoot;
    use horizon_core::{
        nbt::Tag,
        provenance::{AlertKind, Pass},
    };
    for kind in [CartKind::Chest, CartKind::Hopper] {
        with_guests(|game| {
            let (_dir, sink) = vehicle_game(game, "alert");
            game.next_entity += 1;
            let id = game.next_entity;
            let mut cart =
                Minecart::new(id, kind, horizon_core::geometry::Vec3::new(0.5, 64.0, 0.5));
            cart.loot = Some(PendingContainerLoot {
                table: Tag::String("test:pickaxe".into()),
                seed: Some(Tag::Long(1)),
            });
            game.carts.push(cart);
            // The guest takes the pickaxe the cart's loot rolls and puts it in another slot.
            let (window, slot) = open_vehicle(game, id);
            click_vehicle(game, window, slot, 0);
            let pickaxe = guest_carried(game).unwrap();
            assert!(pickaxe.stack_id.is_tracked(), "{pickaxe:?}");
            click_vehicle(game, window, if slot == 0 { 1 } else { 0 }, 0);
            assert!(guest_carried(game).is_none());
            game.guest_close_menus_and_tell(12);

            let registry = &game.pack.assets.registry.clone();
            let hopper = (0, 63, 0);
            let state = registry.default_state("minecraft:hopper").unwrap();
            game.world.set(hopper.0, hopper.1, hopper.2, state).unwrap();
            (game.world.block_entities)
                .insert(hopper, BlockEntity::for_block("minecraft:hopper").unwrap());
            game.world.game_time += 1;
            game.tick_hopper(hopper);
            let taken = game.world.block_entities[&hopper].slots()[0].clone();
            assert!(
                taken.is_some_and(|s| s.stack_id.same_id(pickaxe.stack_id)),
                "{kind:?}: the hopper took no pickaxe"
            );
            let census = game.collect_chunk_provenance([(0, 0)]).unwrap();
            game.publish_provenance_census(Pass::Save, &census);
            let mut alerts = Vec::new();
            sink.alerts(&mut alerts);
            assert!(alerts.is_empty(), "{kind:?}: {alerts:#?}");

            // A copy of it in a chest in the next chunk.
            game.world.chunks.insert(
                (1, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(1, 0)),
            );
            let chest = (20, 64, 0);
            let state = registry.default_state("minecraft:chest").unwrap();
            game.world.set(chest.0, chest.1, chest.2, state).unwrap();
            let mut copy = BlockEntity::for_block("minecraft:chest").unwrap();
            copy.slots_mut()[0] = Some(pickaxe.clone());
            game.world.block_entities.insert(chest, copy);
            for chunk in [(1, 0), (0, 0)] {
                let census = game.collect_chunk_provenance([chunk]).unwrap();
                game.publish_provenance_census(Pass::Save, &census);
            }
            sink.alerts(&mut alerts);
            assert!(
                alerts
                    .iter()
                    .any(|a| matches!(a.kind, AlertKind::LocationCollision)
                        && &*a.item == "minecraft:diamond_pickaxe"),
                "{kind:?}: {alerts:#?}"
            );
        });
    }
}

/// A hopper under the vehicles, holding `items`.
fn hopper_under(game: &mut Game<'_>, items: Vec<Option<ItemStack>>) -> (i32, i32, i32) {
    let registry = &game.pack.assets.registry;
    let hopper = (0, 63, 0);
    let state = registry.default_state("minecraft:hopper").unwrap();
    game.world.set(hopper.0, hopper.1, hopper.2, state).unwrap();
    let mut entity = BlockEntity::for_block("minecraft:hopper").unwrap();
    for (slot, item) in entity.slots_mut().iter_mut().zip(items) {
        *slot = item;
    }
    game.world.block_entities.insert(hopper, entity);
    hopper
}

fn cart_with(game: &mut Game<'_>, items: &[(usize, ItemStack)]) -> u32 {
    game.next_entity += 1;
    let id = game.next_entity;
    let mut cart = Minecart::new(
        id,
        CartKind::Chest,
        horizon_core::geometry::Vec3::new(0.5, 64.0, 0.5),
    );
    for (slot, item) in items {
        cart.items[*slot] = Some(item.clone());
    }
    game.carts.push(cart);
    id
}

fn trace(sink: &dyn horizon_core::provenance::Sink, id: StackId) -> Vec<String> {
    sink.query_as(0, &Query::Trace(id), 1, Actor::Server).lines
}

/// A hopper taking a torch out of a chest minecart leaves the cart's other stacks out of
/// what it records: a pickaxe whose ID the ledger ended, as an rc11 ledger can hold one,
/// raises nothing and keeps its record.
#[test]
#[ignore = "daily"]
fn provenance_a_hopper_take_from_a_vehicle_records_only_the_stack_it_moves() {
    with_guests(|game| {
        use horizon_core::provenance::Destroy;
        let (_dir, sink) = vehicle_game(game, "alert");
        let mut pickaxe = ItemStack::new("minecraft:diamond_pickaxe", 1);
        pickaxe.stack_id = StackId::from_raw(sink.reserve(1).start);
        let id = cart_with(
            game,
            &[
                (0, ItemStack::new("minecraft:torch", 2)),
                (1, pickaxe.clone()),
            ],
        );
        let uuid = game.provenance_entity_uuid(id);
        let ended = Held {
            at: Location::Entity { uuid, slot: 1 },
            id: pickaxe.stack_id,
            item: pickaxe.item.clone(),
            count: 1,
            max: 1,
            origin: Origin::Kept,
        };
        let _ = sink.transaction(
            &Transaction::new(1, Actor::Server, Cause::Destroy(Destroy::Used))
                .closed(true)
                .before(std::slice::from_ref(&ended))
                .destroyed(std::slice::from_ref(&ended)),
        );
        let before = trace(&*sink, pickaxe.stack_id);
        let hopper = hopper_under(game, Vec::new());
        game.world.game_time += 1;
        game.tick_hopper(hopper);
        let taken = game.world.block_entities[&hopper].slots()[0].clone();
        assert_eq!(
            taken.map(|s| (s.item.to_string(), s.count)),
            Some(("minecraft:torch".into(), 1))
        );
        let cart = game.carts.iter().find(|c| c.id == id).unwrap();
        assert!(
            cart.items[1]
                .as_ref()
                .is_some_and(|s| s.stack_id.same_id(pickaxe.stack_id))
        );
        let mut alerts = Vec::new();
        sink.alerts(&mut alerts);
        assert!(alerts.is_empty(), "{alerts:#?}");
        assert_eq!(trace(&*sink, pickaxe.stack_id), before);
    });
}

/// With every stack tracked, one diamond a hopper takes out of a chest minecart and merges
/// into its own diamonds ends the cart stack's ID as merged: it is no longer in the cart.
#[test]
#[ignore = "daily"]
fn provenance_a_hopper_merge_from_a_vehicle_ends_the_merged_id() {
    with_guests(|game| {
        let (_dir, sink) = vehicle_game_tracking(game, "alert", "all");
        let ids = sink.reserve(2);
        let mut single = ItemStack::new("minecraft:diamond", 1);
        single.stack_id = StackId::from_raw(ids.start);
        let mut kept = ItemStack::new("minecraft:diamond", 3);
        kept.stack_id = StackId::from_raw(ids.start + 1);
        let id = cart_with(game, &[(0, single.clone())]);
        // The ledger has the single diamond in the cart's slot, as the entity census files it.
        let uuid = game.provenance_entity_uuid(id);
        let in_cart = Held {
            at: Location::Entity { uuid, slot: 0 },
            id: single.stack_id,
            item: single.item.clone(),
            count: 1,
            max: 64,
            origin: Origin::Kept,
        };
        let _ = sink.transaction(
            &Transaction::new(1, Actor::Server, Cause::Tick).after(std::slice::from_ref(&in_cart)),
        );
        assert!(
            trace(&*sink, single.stack_id)
                .iter()
                .any(|l| l.contains(" home=Entity("))
        );
        let hopper = hopper_under(game, vec![Some(kept.clone())]);
        // The ledger has the hopper's diamonds in their slot, from the chunk's census.
        let census = game.collect_chunk_provenance([(0, 0)]).unwrap();
        game.publish_provenance_census(horizon_core::provenance::Pass::Load, &census);
        let dim = horizon_client::lan::provenance::dimension_id(game.dim.id());
        let in_hopper = Location::Block {
            dim,
            pos: [hopper.0, hopper.1, hopper.2],
            slot: 0,
        };
        assert!(sink.live_at(kept.stack_id, in_hopper));
        assert!(sink.live_at(single.stack_id, in_cart.at));
        game.world.game_time += 1;
        game.tick_hopper(hopper);
        let merged = game.world.block_entities[&hopper].slots()[0]
            .clone()
            .unwrap();
        assert_eq!(merged.count, 4);
        assert!(merged.stack_id.same_id(kept.stack_id));
        let mut alerts = Vec::new();
        sink.alerts(&mut alerts);
        assert!(alerts.is_empty(), "{alerts:#?}");
        let gone = trace(&*sink, single.stack_id);
        assert!(
            gone.iter().any(|l| l.ends_with("has no live entry.")),
            "{gone:#?}"
        );
        let into = trace(&*sink, kept.stack_id);
        assert!(into.iter().any(|l| l.contains(" count=4 ")), "{into:#?}");
        assert!(sink.live_at(kept.stack_id, in_hopper));
    });
}

/// An rc11 ledger after a save and a clean reopen, with a stack in a chest minecart whose ID
/// it ended: rc11's click that put the stack in the cart left the cart's slot out of its
/// after. A hopper's take of that stack, whole or one of it, moves it and raises nothing.
fn a_hopper_take_of_a_stack_an_rc11_click_ended(game: &mut Game<'_>, stack: ItemStack) {
    use horizon_core::provenance::{Census, Flush, Pass, Place};
    let (dir, sink) = vehicle_game(game, "alert");
    let mut stack = stack;
    stack.stack_id = StackId::from_raw(sink.reserve(1).start);
    let player = 12;
    let carried = Held {
        at: Location::PlayerSlot { player, slot: 0 },
        id: stack.stack_id,
        item: stack.item.clone(),
        count: stack.count,
        max: stack.max_stack_size(game.items()),
        origin: Origin::Kept,
    };
    sink.census(&Census {
        tick: 1,
        pass: Pass::Load,
        place: Place::Player(player),
        held: std::slice::from_ref(&carried),
    });
    assert!(sink.live_at(stack.stack_id, carried.at));
    // rc11's click: the stack leaves the player, and the cart's slot it went to is not in it.
    let _ = sink.transaction(
        &Transaction::new(
            2,
            Actor::Player {
                uuid: player,
                creative: false,
                op: 0,
            },
            Cause::Click { menu: 1, mode: 0 },
        )
        .closed(true)
        .before(std::slice::from_ref(&carried)),
    );
    let id = cart_with(game, &[(0, stack.clone())]);
    let mut alerts = Vec::new();
    sink.alerts(&mut alerts);
    assert!(alerts.is_empty(), "{alerts:#?}");

    // Saved and reopened clean.
    sink.flush(Flush::Shutdown);
    game.lan.as_mut().unwrap().hub.set_provenance(None);
    assert_eq!(std::sync::Arc::strong_count(&sink), 1);
    drop(sink);
    let sink = install_ledger(game, dir.path(), "alert", "valuables");
    let status = antidupe_status(&*sink);
    assert!(
        !status.iter().any(|l| l.starts_with("unconfirmed at crash")),
        "{status:#?}"
    );
    let ended = trace(&*sink, stack.stack_id);
    assert!(!ended.iter().any(|l| l.contains(" home=")), "{ended:#?}");
    let uuid = game.provenance_entity_uuid(id);
    assert!(!sink.live_at(stack.stack_id, Location::Entity { uuid, slot: 0 }));

    let hopper = hopper_under(game, Vec::new());
    game.world.game_time += 1;
    game.tick_hopper(hopper);
    let taken = game.world.block_entities[&hopper].slots()[0].clone();
    assert_eq!(
        taken.as_ref().map(|s| (s.item.to_string(), s.count)),
        Some((stack.item.to_string(), 1))
    );
    let cart = game.carts.iter().find(|c| c.id == id).unwrap();
    if stack.count == 1 {
        assert!(taken.is_some_and(|s| s.stack_id.same_id(stack.stack_id)));
        assert!(cart.items[0].is_none());
    } else {
        let left = cart.items[0].as_ref().unwrap();
        assert_eq!(left.count, stack.count - 1);
        assert!(left.stack_id.same_id(stack.stack_id));
    }
    sink.alerts(&mut alerts);
    assert!(alerts.is_empty(), "{alerts:#?}");
}

#[test]
#[ignore = "daily"]
fn provenance_a_hopper_take_of_a_pickaxe_an_rc11_click_ended_raises_nothing() {
    with_guests(|game| {
        a_hopper_take_of_a_stack_an_rc11_click_ended(
            game,
            ItemStack::new("minecraft:diamond_pickaxe", 1),
        )
    });
}

/// A pickaxe does not split: the partial take is of diamonds, a stack `valuables` tracks.
#[test]
#[ignore = "daily"]
fn provenance_a_hopper_partial_take_of_diamonds_an_rc11_click_ended_raises_nothing() {
    with_guests(|game| {
        a_hopper_take_of_a_stack_an_rc11_click_ended(game, ItemStack::new("minecraft:diamond", 3))
    });
}

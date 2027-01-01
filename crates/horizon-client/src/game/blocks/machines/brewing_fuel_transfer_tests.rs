use super::*;
use crate::game::native_entity_refs::tests::with_game;
use horizon_client::brewing::BrewingStand;
use horizon_client::entities::ItemEntity;

use mod_api::HostTransaction;

struct PrepareProbe {
    calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    fill: bool,
}

#[mod_api::__subscriptions]
impl mod_api::Hooks for PrepareProbe {
    fn prepare_hopper_transfer(
        &self,
        host: &mut dyn mod_api::ServerHost,
        _: &mut mod_api::PrepareHopperTransferEvent,
    ) {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self.fill {
            let level = host.level("minecraft:overworld").unwrap();
            let items = level
                .capability(host, &mod_api::ITEMS, [8, 64, 8], None)
                .unwrap();
            let stack = mod_api::ItemStack::new(
                mod_api::__private::item_key("minecraft:stone").unwrap(),
                1,
            )
            .unwrap();
            let resource = mod_api::ItemResource::of(&stack);
            host.transaction(|host, tx| {
                assert_eq!(items.insert(host, tx, 0, &resource, 1), 1);
                Ok::<_, ()>(())
            })
            .unwrap();
        }
    }
}

fn check_prepare_transfer(fill: bool) {
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "prepare_probe",
        Box::new(PrepareProbe {
            calls: calls.clone(),
            fill,
        }),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            let pos = (8, 64, 8);
            let state = game
                .pack
                .assets
                .registry
                .default_state("minecraft:hopper")
                .unwrap();
            game.world.set(pos.0, pos.1, pos.2, state).unwrap();
            game.world
                .block_entities
                .insert(pos, BlockEntity::Chest(vec![None; HOPPER_SLOTS]));
            if fill {
                let chest = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:chest")
                    .unwrap();
                game.world.set(8, 63, 8, chest).unwrap();
                game.world
                    .block_entities
                    .insert((8, 63, 8), BlockEntity::Chest(vec![None; 27]));
            }
            game.hopper_try_move_items(pos);
            assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
            if fill {
                let containers = game.containers();
                let target = containers.view((8, 63, 8), false).unwrap();
                assert_eq!(
                    containers.get(&target, 0).unwrap().item.as_ref(),
                    "minecraft:stone"
                );
                assert_eq!(containers.get(&target, 0).unwrap().count, 1);
                assert!(containers.is_empty(&containers.view(pos, false).unwrap()));
                assert_eq!(game.block_activity.hoppers[&pos].cooldown, 8);
            }
        })
    });
}

#[test]
#[ignore = "daily"]
fn empty_hopper_dispatches_prepare_transfer() {
    check_prepare_transfer(false);
}

#[test]
#[ignore = "daily"]
fn prepare_transfer_inventory_write_is_ejected() {
    check_prepare_transfer(true);
}

/// `HopperBlockEntity.entityInside` uses `Hopper.SUCK_AABB`, the full-width
/// column, not the old 12-wide bowl: with a solid block above (so the
/// block-tick pickup refuses), an item on the outer rim still goes in.
#[test]
#[ignore = "daily"]
fn a_hopper_catches_an_item_on_its_outer_rim() {
    with_game(|game| {
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        let (x, y, z) = (8, 64, 8);
        let hopper = game
            .pack
            .assets
            .registry
            .default_state("minecraft:hopper")
            .unwrap();
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        game.world.set(x, y, z, hopper).unwrap();
        game.world.set(x, y + 1, z, stone).unwrap();
        game.block_activity.hoppers.insert(
            game.world.block_entities.stored((x, y, z)),
            super::HopperState::default(),
        );
        game.world
            .block_entities
            .insert((x, y, z), BlockEntity::Chest(vec![None; 5]));
        let mut item = ItemEntity::new(
            2,
            ItemStack::new("minecraft:stone", 1),
            Vec3::new(f64::from(x) - 0.05, f64::from(y) + 0.7, f64::from(z) + 0.5),
            Vec3::ZERO,
            0.0,
        );
        item.previous = Vec3::new(f64::from(x) - 0.1, f64::from(y) + 0.7, f64::from(z) + 0.5);
        game.dropped.push(item);
        game.hoppers_catch_items(&FxHashMap::default());
        assert!(game.dropped.is_empty(), "the rim item was not taken");
    });
}

/// A hopper with a stone item (id 2) resting in its bowl, `ticks` old: with 1, a tick the item
/// does not move (1 + 2 is not a multiple of 4); with 2, the one tick of four it moves.
fn hopper_under_a_resting_item(game: &mut Game<'_>, ticks: u32) -> Pos {
    game.world.chunks.insert(
        (0, 0),
        std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
    );
    let pos = (8, 64, 8);
    let hopper = game
        .pack
        .assets
        .registry
        .default_state("minecraft:hopper")
        .unwrap();
    game.world.set(pos.0, pos.1, pos.2, hopper).unwrap();
    game.block_activity.hoppers.insert(
        game.world.block_entities.stored(pos),
        HopperState::default(),
    );
    game.world
        .block_entities
        .insert(pos, BlockEntity::Chest(vec![None; HOPPER_SLOTS]));
    let at = Vec3::new(8.5, 64.0 + 11.0 / 16.0, 8.5);
    let mut item = ItemEntity::new(2, ItemStack::new("minecraft:stone", 3), at, Vec3::ZERO, 0.0);
    item.previous = at;
    item.on_ground = true;
    item.ticks = ticks;
    game.dropped.push(item);
    pos
}

/// On an aliased level a hopper keeps one cooldown, reached at any alias: caught at its stored
/// position, read and ticked at the alias 4 chunks east, and still one entry.
#[test]
#[ignore = "daily"]
fn a_hopper_keeps_one_cooldown_at_every_alias() {
    with_game(|game| {
        game.world
            .set_alias(horizon_core::chunk_alias::LevelAlias::new(Some(
                std::sync::Arc::new(horizon_core::chunk_alias::RepeatX(4)),
            )));
        let pos = hopper_under_a_resting_item(game, 1);
        game.hoppers_catch_items(&FxHashMap::from_iter([(2, None)]));
        let alias = (pos.0 + 64, pos.1, pos.2);
        assert_eq!(game.hopper_cooldown(alias), 8);
        game.tick_hopper(alias);
        assert_eq!(game.hopper_cooldown(pos), 7);
        assert_eq!(game.block_activity.hoppers.len(), 1);
    });
}

/// An item resting in the bowl that ran its tick without moving is caught
/// in the entity phase all the same: the hopper's own tick then counts
/// the new cooldown down to 7 in that tick.
#[test]
#[ignore = "daily"]
fn a_hopper_catches_a_resting_item_on_a_tick_it_does_not_move() {
    with_game(|game| {
        let pos = hopper_under_a_resting_item(game, 1);
        game.hoppers_catch_items(&FxHashMap::from_iter([(2, None)]));
        assert!(game.dropped.is_empty(), "the resting item was not taken");
        assert_eq!(game.block_activity.hoppers[&pos].cooldown, 8);
        game.tick_hopper(pos);
        assert_eq!(game.block_activity.hoppers[&pos].cooldown, 7);
        let containers = game.containers();
        let view = containers.view(pos, false).unwrap();
        assert_eq!(containers.get(&view, 0).unwrap().count, 3);
    });
}

/// A resting item that did not run its tick (an entity-ticking chunk it is
/// not in, a tick a mod canceled) is not caught in the entity phase, also
/// when its count stopped on the tick of four it would move: the hopper's
/// own tick takes it, and keeps the full cooldown of 8.
#[test]
#[ignore = "daily"]
fn a_hopper_leaves_a_resting_item_that_did_not_tick_to_its_own_tick() {
    for ticks in [1, 2] {
        with_game(|game| {
            let pos = hopper_under_a_resting_item(game, ticks);
            let cooldown = game.block_activity.hoppers[&pos].cooldown;
            game.hoppers_catch_items(&FxHashMap::default());
            assert_eq!(
                game.dropped.len(),
                1,
                "an item {ticks} ticks old that did not tick was taken"
            );
            assert_eq!(game.block_activity.hoppers[&pos].cooldown, cooldown);
            game.tick_hopper(pos);
            assert!(
                game.dropped.is_empty(),
                "the hopper's own tick did not take it"
            );
            assert_eq!(game.block_activity.hoppers[&pos].cooldown, 8);
        });
    }
}

#[test]
#[ignore = "daily"]
fn an_enabled_hopper_catches_an_item_overlapping_a_disabled_hopper() {
    check_adjacent_hopper_pickup(false, 8.93);
}

#[test]
#[ignore = "daily"]
fn a_westbound_item_between_hoppers_goes_into_the_east_hopper() {
    check_adjacent_hopper_pickup(true, 9.05);
}

/// A hopper at y 79 reaches from its bowl (section 4) into the block above (section 5).
/// Each item is (kind, y); items get ids from 1 and join in this order, then `then`
/// runs. Returns the kind the hopper takes.
fn hopper_takes_first(items: &[(&str, f64)], then: impl FnOnce(&mut Game<'_>)) -> String {
    let mut taken = String::new();
    with_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
        let pos = (8, 79, 8);
        let hopper = game
            .pack
            .assets
            .registry
            .default_state("minecraft:hopper")
            .unwrap();
        game.world.set(pos.0, pos.1, pos.2, hopper).unwrap();
        game.world
            .block_entities
            .insert(pos, BlockEntity::Chest(vec![None; HOPPER_SLOTS]));
        for (id, &(kind, y)) in (1..).zip(items) {
            let at = Vec3::new(8.5, y, 8.5);
            let mut item = ItemEntity::new(id, ItemStack::new(kind, 3), at, Vec3::ZERO, 0.0);
            item.no_gravity = true;
            game.dropped.push(item);
        }
        then(game);
        game.hopper_try_move_items(pos);
        assert_eq!(game.dropped.len(), items.len() - 1, "one item is taken");
        let containers = game.containers();
        let view = containers.view(pos, false).unwrap();
        taken = containers.get(&view, 0).unwrap().item.to_string();
    });
    taken
}

fn set(tag: &mut Tag, key: &str, value: Tag) {
    let Tag::Compound(tag) = tag else {
        panic!("an entity's compound")
    };
    tag.insert(key.into(), value);
}

/// `/data merge entity` on item `id`, as `edit` changes its saved compound.
fn edit_item(game: &mut Game<'_>, id: u32, edit: impl FnOnce(&mut Tag)) {
    let item = game.dropped.iter().find(|item| item.id == id).unwrap();
    let mut tag = horizon_client::entity_nbt::item_entity_to_nbt(item, [0, 0, 0, 1], None);
    edit(&mut tag);
    game.apply_entity_nbt(crate::game::commands::Target::Item(id), tag)
        .unwrap();
}

#[test]
#[ignore = "daily"]
fn a_hopper_takes_a_lower_sections_item_before_one_that_joined_first() {
    let taken = hopper_takes_first(
        &[("minecraft:stone", 80.5), ("minecraft:dirt", 79.75)],
        |_| {},
    );
    assert_eq!(taken, "minecraft:dirt");
}

#[test]
#[ignore = "daily"]
fn a_hopper_takes_one_sections_items_in_the_order_they_entered_it() {
    // The first is higher, so this is not the lower one first.
    let taken = hopper_takes_first(
        &[("minecraft:stone", 79.9), ("minecraft:dirt", 79.75)],
        |_| {},
    );
    assert_eq!(taken, "minecraft:stone");
    // It joined first, but `/tp` moved it into the bowl's section after the dirt.
    let taken = hopper_takes_first(
        &[("minecraft:stone", 80.5), ("minecraft:dirt", 79.75)],
        |game| {
            game.teleport_to_in_level(
                crate::game::commands::Target::Item(1),
                [8.5, 79.9, 8.5],
                None,
                [false; 3],
                false,
                false,
            )
        },
    );
    assert_eq!(taken, "minecraft:dirt");
}

#[test]
#[ignore = "daily"]
fn data_on_an_item_keeps_its_place_in_its_section_unless_it_moves_it_out() {
    // An edit that leaves it in its section keeps the dirt behind the stone.
    let taken = hopper_takes_first(
        &[("minecraft:stone", 79.9), ("minecraft:dirt", 79.75)],
        |game| edit_item(game, 2, |tag| set(tag, "Age", Tag::Short(7))),
    );
    assert_eq!(taken, "minecraft:stone");
    // A `Pos` into the bowl's section files the stone there after the dirt.
    let taken = hopper_takes_first(
        &[("minecraft:stone", 80.5), ("minecraft:dirt", 79.75)],
        |game| {
            edit_item(game, 1, |tag| {
                let pos = [8.5, 79.9, 8.5].map(|v: f64| Tag::Double(v.to_bits()));
                set(tag, "Pos", Tag::List(pos.to_vec()));
            })
        },
    );
    assert_eq!(taken, "minecraft:dirt");
}

#[test]
#[ignore = "daily"]
fn a_rising_item_clears_the_hoppers_cell_before_crossing_its_edge() {
    with_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
        let hopper = game
            .pack
            .assets
            .registry
            .default_state("minecraft:hopper")
            .unwrap();
        let cases = [
            (2, Vec3::new(8.75, 64.8, 8.5), Vec3::new(0.24, 0.25, 0.0)),
            // A straight sweep visits the hopper cell in this case.
            (3, Vec3::new(8.85, 64.65, 10.5), Vec3::new(0.14, 0.4, 0.0)),
        ];
        for (id, start, velocity) in cases {
            let pos = (9, 64, start.z as i32);
            game.world.set(pos.0, pos.1, pos.2, hopper).unwrap();
            game.world
                .block_entities
                .insert(pos, BlockEntity::Chest(vec![None; HOPPER_SLOTS]));
            let mut item = ItemEntity::new(
                id,
                ItemStack::new("minecraft:stone", 1),
                start,
                velocity,
                0.0,
            );
            item.no_gravity = true;
            game.ticked_entities_through = id;
            game.dropped.push(item);
        }

        let original_moves = game.tick_items();
        for (id, start, velocity) in cases {
            assert_eq!(original_moves.get(&id), Some(&Some(velocity)));
            let item = game.dropped.iter().find(|item| item.id == id).unwrap();
            assert_eq!(item.position, start.add_vector(velocity));
        }
        // Y resolves first, so the item's box clears y=65 before x enters the hopper cell.
        game.hoppers_catch_items(&original_moves);

        assert_eq!(game.dropped.len(), cases.len());
        let containers = game.containers();
        for (_, start, _) in cases {
            let view = containers.view((9, 64, start.z as i32), false).unwrap();
            assert!(containers.is_empty(&view));
        }
    });
}

fn check_adjacent_hopper_pickup(west_enabled: bool, previous_x: f64) {
    with_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
        let west = (8, 64, 8);
        let east = (9, 64, 8);
        let registry = &game.pack.assets.registry;
        let enabled = registry.default_state("minecraft:hopper").unwrap();
        let west_state = if west_enabled {
            enabled
        } else {
            let mut disabled = registry.state(enabled).unwrap().clone();
            disabled.properties.insert("enabled".into(), "false".into());
            registry.id(&disabled).unwrap()
        };
        let stone = registry.default_state("minecraft:stone").unwrap();
        for ((x, y, z), state) in [(west, west_state), (east, enabled)] {
            game.world.set(x, y, z, state).unwrap();
            game.world.set(x, y + 1, z, stone).unwrap();
            game.block_activity.hoppers.insert(
                game.world.block_entities.stored((x, y, z)),
                HopperState::default(),
            );
            game.world
                .block_entities
                .insert((x, y, z), BlockEntity::Chest(vec![None; HOPPER_SLOTS]));
        }
        // The item overlaps both pickup boxes and reaches into the west hopper's old bowl.
        let mut item = ItemEntity::new(
            2,
            ItemStack::new("minecraft:stone", 1),
            Vec3::new(8.95, 64.7, 8.5),
            Vec3::ZERO,
            0.0,
        );
        item.previous = Vec3::new(previous_x, 64.7, 8.5);
        let original_moves =
            FxHashMap::from_iter([(item.id, Some(item.position.subtract(item.previous)))]);
        game.dropped.push(item);
        game.hoppers_catch_items(&original_moves);

        assert!(game.dropped.is_empty());
        let containers = game.containers();
        let stayed_empty = containers.view(west, false).unwrap();
        assert!(containers.is_empty(&stayed_empty));
        let collected = containers.view(east, false).unwrap();
        let stack = containers.get(&collected, 0).unwrap();
        assert_eq!(stack.item.as_ref(), "minecraft:stone");
        assert_eq!(stack.count, 1);
    });
}

/// The full and empty checks of a hopper, a chest and a double chest, over stacks that are
/// short, full, past their limit, empty, or carry their own limit.
#[test]
#[ignore = "daily"]
fn full_and_empty_checks_follow_every_slots_own_limit() {
    with_game(|game| {
        let first = (4, 64, 4);
        let second = (5, 64, 4);
        let stack = |item: &str, count| Some(ItemStack::new(item, count));
        let own_limit = |count| {
            let mut stack = ItemStack::new("minecraft:stone", count);
            stack.data_mut().set_other(
                "minecraft:max_stack_size",
                Some(horizon_core::nbt::Tag::Int(16)),
            );
            Some(stack)
        };
        // One slot's stack, whether a push finds the slot full, whether a pull does
        // (`HopperBlockEntity.inventoryFull`: exactly full), and whether it is empty.
        let cases = [
            (None, false, false, true),
            (stack("minecraft:stone", 0), false, false, true),
            (stack("minecraft:stone", 63), false, false, false),
            (stack("minecraft:stone", 64), true, true, false),
            (stack("minecraft:stone", 65), true, false, false),
            (stack("minecraft:ender_pearl", 15), false, false, false),
            (stack("minecraft:ender_pearl", 16), true, true, false),
            (stack("minecraft:diamond_sword", 1), true, true, false),
            (own_limit(15), false, false, false),
            (own_limit(16), true, true, false),
            (own_limit(64), true, false, false),
        ];
        let full = || vec![stack("minecraft:stone", 64); 27];
        for (held, takes_none, exactly_full, empty) in cases {
            for slot in [0, 13, 26, 27, 53] {
                let (mut one, mut two) = (full(), full());
                let (mut bare_one, mut bare_two) = (vec![None; 27], vec![None; 27]);
                if slot < 27 {
                    one[slot] = held.clone();
                    bare_one[slot] = held.clone();
                } else {
                    two[slot - 27] = held.clone();
                    bare_two[slot - 27] = held.clone();
                }
                let double = View {
                    parts: Parts::Two([(first, 27), (second, 27)]),
                    kind: Kind::Generic,
                    container: None,
                };
                let mut put = |one, two| {
                    let entities = &mut game.world.block_entities;
                    entities.insert(first, BlockEntity::Chest(one));
                    entities.insert(second, BlockEntity::Chest(two));
                };
                put(one, two);
                assert_eq!(
                    game.inventory_is_full(&double, Direction::Up),
                    takes_none,
                    "{held:?} in {slot}"
                );
                assert_eq!(game.hopper_is_stacked(&double), exactly_full, "{held:?}");
                let mut put = |one, two| {
                    let entities = &mut game.world.block_entities;
                    entities.insert(first, BlockEntity::Chest(one));
                    entities.insert(second, BlockEntity::Chest(two));
                };
                put(bare_one, bare_two);
                assert_eq!(
                    game.inventory_is_empty(&double),
                    empty,
                    "{held:?} in {slot}"
                );
                assert_eq!(game.containers().is_empty(&double), empty, "{held:?}");
            }
        }
        // A half that is gone has no full slot, and nothing in it.
        game.world
            .block_entities
            .insert(first, BlockEntity::Chest(full()));
        game.world.block_entities.remove(&second);
        let double = View {
            parts: Parts::Two([(second, 27), (first, 27)]),
            kind: Kind::Generic,
            container: None,
        };
        assert!(!game.inventory_is_full(&double, Direction::Up));
        assert!(!game.inventory_is_empty(&double));
    });
}

#[test]
#[ignore = "daily"]
fn an_idle_hopper_sleeps_and_wakes_for_what_it_could_take() {
    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        let pos = (8, 64, 8);
        let above = (8, 65, 8);
        let block = |game: &mut Game<'_>, at: Pos, name: &str| {
            let state = game.pack.assets.registry.default_state(name).unwrap();
            game.world.set(at.0, at.1, at.2, state).unwrap();
        };
        block(game, pos, "minecraft:hopper");
        game.world
            .block_entities
            .insert(pos, BlockEntity::Chest(vec![None; HOPPER_SLOTS]));
        game.tick_hopper(pos);
        assert!(game.world.block_entities.is_asleep(&pos));
        // A chest filled above wakes it, and it takes from the chest.
        block(game, above, "minecraft:chest");
        game.world
            .block_entities
            .insert(above, BlockEntity::Chest(vec![None; 27]));
        assert!(!game.world.block_entities.is_asleep(&pos));
        game.tick_hopper(pos);
        assert!(
            !game.world.block_entities.is_asleep(&pos),
            "a chest is above"
        );
        game.world.block_entities.sleep(pos);
        if let Some(BlockEntity::Chest(slots)) = game.world.block_entities.get_mut(&above) {
            slots[0] = Some(ItemStack::new("minecraft:stone", 3));
        }
        game.container_changed(above);
        assert!(!game.world.block_entities.is_asleep(&pos));
        game.block_activity.hoppers.get_mut(&pos).unwrap().cooldown = 0;
        game.hopper_try_move_items(pos);
        let containers = game.containers();
        let view = containers.view(pos, false).unwrap();
        assert_eq!(containers.get(&view, 0).unwrap().count, 1);
        // A provider whose answer changed above wakes it.
        game.world.block_entities.sleep(pos);
        game.after_commit_here(crate::game::transactions::After::Capabilities(above));
        assert!(!game.world.block_entities.is_asleep(&pos));
    });
}

#[test]
#[ignore = "daily"]
fn hopper_brewing_fuel_transfer_respects_stack_components() {
    with_game(|game| {
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        let hopper_pos = (8, 64, 8);
        let stand_pos = (9, 64, 8);
        for (pos, block) in [
            (hopper_pos, "minecraft:hopper"),
            (stand_pos, "minecraft:brewing_stand"),
        ] {
            let state = game.pack.assets.registry.default_state(block).unwrap();
            game.world.set(pos.0, pos.1, pos.2, state).unwrap();
        }
        let default = ItemStack::new("minecraft:blaze_powder", 2);
        let mut custom = ItemStack::new("minecraft:stone", 2);
        custom.data_mut().set_loot_component(
            "minecraft:brewing_fuel",
            &Some(
                horizon_core::json_nbt::json_to_tag(
                    &serde_json::json!({"uses": 7, "speed_multiplier": 2.5}),
                )
                .unwrap(),
            ),
        );
        let mut removed = default.clone();
        removed.data_mut().set_other(
            "!minecraft:brewing_fuel",
            Some(horizon_core::nbt::Tag::Compound(Default::default())),
        );
        for (stack, accepted) in [
            (default, true),
            (custom, true),
            (removed, false),
            (ItemStack::new("minecraft:stone", 2), false),
        ] {
            game.world
                .block_entities
                .insert(hopper_pos, BlockEntity::Chest(vec![Some(stack); 5]));
            game.world.block_entities.insert(
                stand_pos,
                BlockEntity::Brewing(Box::new(BrewingStand::new())),
            );
            let containers = game.containers();
            let hopper = containers.view(hopper_pos, false).unwrap();
            let stand = containers.view(stand_pos, false).unwrap();
            let fuel = containers.get(&hopper, 0).unwrap();
            assert_eq!(containers.can_place(&stand, 4, fuel), accepted);
            assert_eq!(
                game.eject_into(hopper_pos, &hopper, &stand, Direction::West),
                accepted
            );
            let containers = game.containers();
            assert_eq!(
                containers.get(&hopper, 0).unwrap().count,
                if accepted { 1 } else { 2 }
            );
            assert_eq!(
                containers.get(&stand, 4).map(|s| s.count),
                accepted.then_some(1)
            );
        }
    });
}

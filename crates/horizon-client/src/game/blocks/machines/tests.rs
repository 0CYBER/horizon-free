use super::*;
use crate::game::game_tests::tests::server_game;

#[test]
#[ignore = "daily"]
fn provenance_hopper_merge_preserves_the_pot_stack_identity() {
    use crate::game::native_guest_turn_tests::with_guests;
    use horizon_core::provenance::{Loaded, StackId};
    with_guests(|game| {
        let dir = tempfile::tempdir().unwrap();
        let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
            "[antidupe]\nenabled=true\ntrack='all'\nlog=''",
            dir.path(),
        ) else {
            panic!("ledger did not open");
        };
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .set_provenance(Some(sink.clone()));
        game.build_registries();
        game.set_allow_commands(true);
        game.world
            .chunks
            .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
        game.block_ticks
            .add_empty_chunk(BlockPos::new(0, 0, 0).chunk())
            .unwrap();
        assert!(game.run_command("setblock 4 64 5 hopper[facing=east,enabled=true]{Items:[{Slot:0b,id:\"minecraft:diamond\",count:2}],TransferCooldown:0}"));
        assert!(game.run_command("setblock 5 64 5 decorated_pot"));
        let mut tag = game.pot_data([5, 64, 5]).unwrap();
        let mut item = ItemStack::new("minecraft:diamond", 3);
        item.stack_id = StackId::from_raw(sink.reserve(1).start);
        game.pot_store((5, 64, 5), &mut tag, Some(item.clone()));

        game.world.game_time += 1;
        game.tick_hopper((4, 64, 5));

        let tag = spill::saved_entity(&game.world, [5, 64, 5]).unwrap();
        let merged = game.pot_item_for_transfer(&tag).unwrap();
        assert_eq!(merged.count, 4);
        assert!(merged.stack_id.same_id(item.stack_id));
    });
}

#[test]
#[ignore = "daily"]
fn provenance_a_pot_item_is_in_its_chunk_census() {
    use crate::game::native_guest_turn_tests::with_guests;
    use horizon_core::provenance::{Held, Loaded, Location, StackId};
    with_guests(|game| {
        let dir = tempfile::tempdir().unwrap();
        let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
            "[antidupe]\nenabled=true\ntrack='all'\nlog=''",
            dir.path(),
        ) else {
            panic!("ledger did not open");
        };
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .set_provenance(Some(sink.clone()));
        game.build_registries();
        game.set_allow_commands(true);
        game.world
            .chunks
            .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
        let mut tracked = ItemStack::new("minecraft:diamond", 1);
        tracked.stack_id = StackId::from_raw(sink.reserve(1).start);
        let untracked = ItemStack::new("minecraft:emerald", 2);
        for (x, item) in [(5, tracked.clone()), (6, untracked)] {
            assert!(game.run_command(&format!("setblock {x} 64 5 decorated_pot")));
            let mut tag = game.pot_data([x, 64, 5]).unwrap();
            game.pot_store((x, 64, 5), &mut tag, Some(item));
        }

        let census = game.collect_chunk_provenance([(0, 0)]).unwrap();
        let id = |x| {
            let at = |held: &&Held| matches!(held.at, Location::Block { pos, slot: 0, .. } if pos == [x, 64, 5]);
            (census[0].1.iter())
                .find(at)
                .unwrap_or_else(|| panic!("no pot item at {x} in {census:?}"))
                .id
        };
        assert!(id(5).same_id(tracked.stack_id));
        // The census gives the untracked stack an ID, and the pot keeps it.
        let minted = id(6);
        assert!(minted.is_tracked());
        let tag = spill::saved_entity(&game.world, [6, 64, 5]).unwrap();
        let kept = game.pot_item_for_transfer(&tag).unwrap();
        assert!(kept.stack_id.same_id(minted));

        // A tag left where the block is no longer a pot holds nothing.
        let stone = (game.pack.assets.registry)
            .default_state("minecraft:stone")
            .unwrap();
        game.world.set(6, 64, 5, stone).unwrap();
        assert!(spill::saved_entity(&game.world, [6, 64, 5]).is_some());
        let census = game.collect_chunk_provenance([(0, 0)]).unwrap();
        let at_six = |held: &Held| {
            matches!(
                held.at,
                Location::Block {
                    pos: [6, 64, 5],
                    ..
                }
            )
        };
        assert!(!census[0].1.iter().any(at_six), "{census:?}");
    });
}

#[test]
#[ignore = "daily"]
fn provenance_hopper_partial_and_whole_transfers_round_trip() {
    use crate::game::native_guest_turn_tests::with_guests;
    use horizon_core::provenance::{Loaded, Pass, StackId};

    let dir = tempfile::tempdir().unwrap();
    with_guests(|game| {
        let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
            "[antidupe]\nenabled=true\ntrack='all'\nlog=''",
            dir.path(),
        ) else {
            panic!("ledger did not open");
        };
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .set_provenance(Some(sink.clone()));
        game.save.set_provenance(true);
        game.world
            .chunks
            .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
        let hopper = (2, 65, 2);
        let chest = (2, 64, 2);
        let registry = &game.pack.assets.registry.clone();
        for (pos, block) in [(hopper, "minecraft:hopper"), (chest, "minecraft:chest")] {
            game.world
                .set(pos.0, pos.1, pos.2, registry.default_state(block).unwrap())
                .unwrap();
            game.world
                .block_entities
                .insert(pos, BlockEntity::for_block(block).unwrap());
        }
        let ids = sink.reserve(2);
        let whole_id = StackId::from_raw(ids.start);
        let partial_id = StackId::from_raw(ids.start + 1);
        let mut sword = ItemStack::new("minecraft:diamond_sword", 1);
        sword.stack_id = whole_id;
        let mut diamonds = ItemStack::new("minecraft:diamond", 2);
        diamonds.stack_id = partial_id;
        let slots = game
            .world
            .block_entities
            .get_mut(&hopper)
            .unwrap()
            .slots_mut();
        slots[0] = Some(sword);
        slots[1] = Some(diamonds);
        game.save_level(true).unwrap();

        for tick in 1..=9 {
            game.world.game_time = tick;
            game.tick_hopper(hopper);
        }
        game.save_level(true).unwrap();
        let mut loaded = game.save.load(0, 0, registry, world_biomes!(game)).unwrap();
        let slots = |pos| {
            loaded
                .block_entities
                .iter()
                .find(|(at, _)| *at == pos)
                .unwrap()
                .1
                .slots()
        };
        let from = slots(hopper);
        let into = slots(chest);
        assert!(from[0].is_none());
        let remaining = from[1].as_ref().unwrap();
        let fragment = into[1].as_ref().unwrap();
        assert_eq!(remaining.count, 1);
        assert!(remaining.stack_id.same_id(partial_id));
        assert!(into[0].as_ref().unwrap().stack_id.same_id(whole_id));
        assert_eq!(fragment.count, 1);
        assert!(fragment.stack_id.is_tracked());
        assert!(!fragment.stack_id.same_id(partial_id));

        for (pos, holder) in loaded.block_entities.drain(..) {
            game.world.block_entities.insert(pos, holder);
        }
        let census = game.collect_chunk_provenance([(0, 0)]).unwrap();
        game.publish_provenance_census(Pass::Load, &census);
        let mut alerts = Vec::new();
        sink.alerts(&mut alerts);
        assert!(alerts.is_empty(), "{alerts:?}");
    });
}

#[test]
#[ignore = "daily"]
fn provenance_dropper_and_dispenser_eject_one_item_without_the_stack_identity() {
    use crate::game::native_guest_turn_tests::with_guests;
    use horizon_core::provenance::{Loaded, Pass, StackId};

    let dir = tempfile::tempdir().unwrap();
    with_guests(|game| {
        game.build_registries();
        game.set_allow_commands(true);
        let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
            "[antidupe]\nenabled=true\ntrack='all'\nlog=''",
            dir.path(),
        ) else {
            panic!("ledger did not open");
        };
        let hub = &mut game.lan.as_mut().unwrap().hub;
        hub.set_provenance(Some(sink.clone()));
        game.world
            .chunks
            .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
        game.block_ticks
            .add_empty_chunk(BlockPos::new(0, 0, 0).chunk())
            .unwrap();
        // The dropper faces the chest; the dispenser faces open air.
        let (chest, dropper, dispenser) = ((4, 64, 2), (5, 64, 2), (5, 64, 6));
        assert!(game.run_command("fill 0 63 0 9 63 9 stone"));
        assert!(game.run_command("setblock 4 64 2 chest"));
        assert!(game.run_command("setblock 5 64 2 dropper[facing=west]"));
        assert!(game.run_command("setblock 5 64 6 dispenser[facing=east]"));
        let ids = sink.reserve(2).start;
        for (pos, id) in [(dropper, ids), (dispenser, ids + 1)] {
            let mut diamonds = ItemStack::new("minecraft:diamond", 3);
            diamonds.stack_id = StackId::from_raw(id);
            game.world.block_entities.get_mut(&pos).unwrap().slots_mut()[4] = Some(diamonds);
        }
        let census = game.collect_chunk_provenance([(0, 0)]).unwrap();
        game.publish_provenance_census(Pass::Load, &census);
        let eject = |game: &mut Game<'_>, (x, y, z): Pos| {
            let state = game.world.block(x, y, z);
            game.dispense_from(BlockPos::new(x, y, z), state).unwrap();
        };
        let slot = |game: &Game<'_>, pos: Pos, slot: usize| {
            game.world.block_entities[&pos].slots()[slot].clone()
        };

        // One of three: the rest keeps the ID, the item that left has none of its own yet.
        eject(game, dropper);
        eject(game, dispenser);
        for (pos, id) in [(dropper, ids), (dispenser, ids + 1)] {
            let rest = slot(game, pos, 4).unwrap();
            assert_eq!((rest.count, rest.stack_id.raw()), (2, id));
        }
        let pushed = slot(game, chest, 0).unwrap();
        assert_eq!((pushed.count, pushed.stack_id.raw()), (1, 0));
        assert_eq!(game.dropped.len(), 1);
        let thrown = game.dropped[0].stack.clone();
        assert_eq!((thrown.count, thrown.stack_id.raw()), (1, 0));

        // The last item is the whole stack: it leaves with the ID.
        eject(game, dispenser);
        eject(game, dispenser);
        assert!(slot(game, dispenser, 4).is_none());
        assert_eq!(game.dropped.len(), 3);
        assert_eq!(game.dropped[1].stack.stack_id.raw(), 0);
        assert_eq!(game.dropped[2].stack.stack_id.raw(), ids + 1);

        // A census of the chunk finds every ID once.
        let census = game.collect_chunk_provenance([(0, 0)]).unwrap();
        game.publish_provenance_census(Pass::Save, &census);
        let mut alerts = Vec::new();
        sink.alerts(&mut alerts);
        assert!(alerts.is_empty(), "{alerts:?}");
    });
}

#[test]
#[ignore = "daily"]
fn provenance_quarantine_automation_leaves_a_held_stack_as_it_is() {
    use crate::game::native_guest_turn_tests::with_guests;
    use horizon_core::provenance::{Actor, Loaded, Location, MintSource, Minted, Query, StackId};
    with_guests(|game| {
        let dir = tempfile::tempdir().unwrap();
        let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
            "[antidupe]\nenabled=true\ntrack='all'\nmode='quarantine'\nlog=''",
            dir.path(),
        ) else {
            panic!("ledger did not open");
        };
        let hub = &mut game.lan.as_mut().unwrap().hub;
        hub.set_provenance(Some(sink.clone()));
        game.world
            .chunks
            .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
        // The hopper takes from the chest above it and gives to the one below; the
        // catcher has only an item entity over it.
        let (above, hopper, below) = ((2, 66, 2), (2, 65, 2), (2, 64, 2));
        let (dropper, catcher) = ((5, 64, 2), (8, 65, 2));
        let registry = &game.pack.assets.registry;
        for (pos, block) in [
            (above, "minecraft:chest"),
            (hopper, "minecraft:hopper"),
            (below, "minecraft:chest"),
            (dropper, "minecraft:dropper"),
            (catcher, "minecraft:hopper"),
        ] {
            game.world
                .set(pos.0, pos.1, pos.2, registry.default_state(block).unwrap())
                .unwrap();
            game.world
                .block_entities
                .insert(pos, BlockEntity::for_block(block).unwrap());
        }
        let diamonds = |pos: (i32, i32, i32)| {
            let mut stack = ItemStack::new("minecraft:diamond", 4);
            stack.stack_id = StackId::from_raw(sink.reserve(1).start);
            sink.minted(&Minted {
                tick: 0,
                id: stack.stack_id,
                item: stack.item.clone(),
                count: stack.count,
                actor: Actor::Server,
                source: MintSource::Command,
                at: Location::Block {
                    dim: 0,
                    pos: [pos.0, pos.1, pos.2],
                    slot: 0,
                },
            });
            stack
        };
        let held = [above, hopper, below, dropper, catcher].map(diamonds);
        for (pos, stack) in [above, hopper, below, dropper].into_iter().zip(&held) {
            game.world.block_entities.get_mut(&pos).unwrap().slots_mut()[0] = Some(stack.clone());
        }
        // Loose diamonds the hopper is free to pass on, beside the held ones.
        game.world
            .block_entities
            .get_mut(&hopper)
            .unwrap()
            .slots_mut()[1] = Some(ItemStack::new("minecraft:diamond", 2));
        game.spawn_item(held[4].clone(), [8.5, 66.2, 2.5], [0.0; 3], 0)
            .unwrap();
        let standing = |game: &mut Game<'_>, query: fn(StackId) -> Query, answer: &str| {
            for stack in &held {
                let report = sink.query_as(0, &query(stack.stack_id), 1, Actor::Server);
                assert!(report.lines[0].ends_with(answer), "{:?}", report.lines);
            }
            game.lan.as_mut().unwrap().hub.drain_provenance_alerts();
        };
        let count = |game: &Game<'_>, pos, slot: usize| {
            let slots = game.world.block_entities[&pos].slots();
            slots[slot].as_ref().map_or(0, |stack| stack.count)
        };
        let run = |game: &mut Game<'_>| {
            for _ in 0..9 {
                game.world.game_time += 1;
                game.tick_hopper(hopper);
                game.tick_hopper(catcher);
            }
            let state = game.world.block(dropper.0, dropper.1, dropper.2);
            game.dispense_from(BlockPos::new(dropper.0, dropper.1, dropper.2), state)
                .unwrap();
            [above, hopper, below, dropper].map(|pos| count(game, pos, 0))
        };

        standing(game, Query::Quarantine, " held.");
        assert_eq!(run(game), [4, 4, 4, 4]);
        // A loose diamond went past the held stacks into the chest's next slot.
        assert!(count(game, hopper, 1) < 2 && count(game, below, 1) > 0);
        assert_eq!(game.dropped.len(), 1);
        assert_eq!(game.dropped[0].stack.count, 4);
        assert_eq!(count(game, catcher, 0), 0);

        standing(game, Query::Release, "released.");
        let [above, _, below, dropper] = run(game);
        assert!(above < 4 && below > 4);
        assert_eq!(dropper, 3);
        assert_eq!(count(game, catcher, 0), 4);
    });
}

/// `ShelfBlockEntity.setChanged` (no arguments) posts `BLOCK_ACTIVATE`:
/// a container writing a shelf's slot is a block activation.
#[test]
#[ignore = "daily"]
fn a_container_writing_a_shelf_posts_block_activate() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    let key = (2, 4, 3);
    let state = game
        .pack
        .assets
        .registry
        .default_state("minecraft:oak_shelf")
        .unwrap();
    game.world.set(key.0, key.1, key.2, state).unwrap();
    game.world
        .block_entities
        .insert(key, BlockEntity::Shelf(Box::default()));
    let view = game
        .containers()
        .view(key, false)
        .expect("the shelf's view");
    super::super::sculk::TEST_POSTED_EVENTS.with(|e| *e.borrow_mut() = Some(Vec::new()));

    game.view_changed(&view);

    super::super::sculk::TEST_POSTED_EVENTS.with(|e| {
        assert!(
            e.borrow().as_ref().unwrap().contains(&(
                "minecraft:block_activate",
                [2.5, 4.5, 3.5],
                None
            )),
            "{:?}",
            e.borrow()
        );
    });
}

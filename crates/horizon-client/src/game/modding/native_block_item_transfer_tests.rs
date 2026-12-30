//! One local charge, one slot at each end of a loaded bridge.
use super::api_values::TryIntoApi;
use super::native_live_holder_tests::{mod_holder, with_mod_parts};
use super::{Dim, Game};
use horizon_client::containers::{BlockEntity, ModContainer, ModEnergyBuffer};
use horizon_client::items::ItemStack;
use horizon_core::{nbt::Tag, provenance::StackId};
use mod_api::{
    BlockEntityItemError as SlotError, BlockEntityRef, BlockSlotChange as Change,
    BlockTransferError as Error, ENERGY, HostTransaction, ItemStack as Stack, ServerHost,
    Transaction, transfer_block_items as transfer,
};
use std::sync::Arc;

const POS: [i32; 3] = [1, 64, 1];
const KEY: (i32, i32, i32) = (1, 64, 1);
const NETHER: &str = "minecraft:the_nether";

fn bridge(name: &str, run: impl FnOnce(&mut Game<'_>, BlockEntityRef, BlockEntityRef)) {
    with_mod_parts(name, |root| {
        super::native_entity_refs::tests::with_game_at(root, |game| {
            let (local, remote) = install_bridge(game);
            run(game, local, remote);
        });
    });
}

fn install_bridge(game: &mut Game<'_>) -> (BlockEntityRef, BlockEntityRef) {
    let install = |game: &mut Game<'_>| {
        let entity = mod_holder(game);
        let block = game.world.block(1, 64, 1);
        let slots = ModContainer {
            slots: 2,
            ..Default::default()
        };
        game.world
            .block_entities
            .set_mod_containers([(block.0, Arc::new(slots))].into_iter().collect());
        entity
    };
    let local = install(game);
    let block = game.world.block(1, 64, 1);
    let buffer = ModEnergyBuffer {
        capacity: 100,
        max_insert: 100,
        max_extract: 100,
        insert_faces: [true; 6],
        extract_faces: [true; 6],
    };
    game.world
        .block_entities
        .set_mod_energy([(block.0, Arc::new(buffer))].into_iter().collect());
    let level = local.level(game).unwrap();
    let energy = level.capability(game, &ENERGY, POS, None).unwrap();
    (game as &mut dyn ServerHost)
        .transaction(|host, tx| {
            assert_eq!(energy.insert(host, tx, 20), 20);
            Ok::<_, ()>(())
        })
        .unwrap();
    game.enter_level(Dim::Nether).unwrap();
    let remote = install(game);
    let BlockEntity::Mod(holder) = game.world.block_entities.get_mut(&KEY).unwrap() else {
        panic!()
    };
    let mut stack = ItemStack::new("minecraft:diamond", 5);
    stack.stack_id = StackId::from_raw(42);
    holder.items = vec![Some(stack)];
    game.world.modified.clear();
    game.enter_level(Dim::Overworld).unwrap();
    game.world.modified.clear();
    (local, remote)
}

fn charge(host: &mut dyn ServerHost, tx: &Transaction) -> bool {
    let level = host.level("minecraft:overworld").unwrap();
    let energy = level.capability(host, &ENERGY, POS, None).unwrap();
    energy.extract(host, tx, 7) == 7
}

fn held(game: &mut Game<'_>) -> u32 {
    let level = game.level("minecraft:overworld").unwrap();
    level
        .capability(game, &ENERGY, POS, None)
        .unwrap()
        .amount(game)
}

fn through_wire(change: Change) -> Change {
    let mut out = mod_api::wire::Writer::new();
    out.put(&change);
    mod_api::wire::Reader::decode(out.bytes()).unwrap()
}

fn diamonds(count: u32) -> Option<Stack> {
    Some(
        ItemStack::new("minecraft:diamond", count)
            .try_into_api()
            .unwrap(),
    )
}

#[test]
#[ignore = "daily"]
fn split_and_return_preserve_identity_and_charge_only_committed_moves() {
    const NAME: &str = "game::native_block_item_transfer_tests::split_and_return_preserve_identity_and_charge_only_committed_moves";
    bridge(NAME, |game, local, remote| {
        let start = remote.item_slot(game, 0).unwrap();
        let split = start.clone().unwrap().split(2);
        transfer(
            game,
            through_wire(Change::new(local, 0, None, split.taken)),
            through_wire(Change::new(remote, 0, start, split.remainder)),
            charge,
        )
        .unwrap();
        let here = local.item_slot(game, 0).unwrap();
        let there = remote.item_slot(game, 0).unwrap();
        assert_eq!(here, diamonds(2));
        assert_eq!(there, diamonds(3));
        assert_eq!(
            mod_api::__private::item_stack_origin(here.as_ref().unwrap()).raw(),
            0
        );
        assert_eq!(
            mod_api::__private::item_stack_origin(there.as_ref().unwrap()).raw(),
            42
        );
        assert_eq!(held(game), 13);
        assert!(game.world.modified.contains(&(0, 0)));
        assert!(
            game.levels
                .parked_world_of(NETHER)
                .unwrap()
                .modified
                .contains(&(0, 0))
        );
        transfer(
            game,
            Change::new(local, 0, here, None),
            Change::new(remote, 0, there, diamonds(5)),
            charge,
        )
        .unwrap();
        assert_eq!(local.item_slot(game, 0), Ok(None));
        assert_eq!(remote.item_slot(game, 0), Ok(diamonds(5)));
        assert_eq!(held(game), 6);
        let world = game.levels.parked_world_mut_of(NETHER).unwrap();
        let BlockEntity::Mod(holder) = world.block_entities.get_mut(&KEY).unwrap() else {
            panic!()
        };
        let mut child = ItemStack::new("minecraft:iron_ingot", 1);
        child.stack_id = StackId::from_raw(43);
        holder.items[0]
            .as_mut()
            .unwrap()
            .data_mut()
            .container
            .push((0, child));
        let whole = remote.item_slot(game, 0).unwrap();
        let split = whole.clone().unwrap().split(2);
        assert_eq!(
            transfer(
                game,
                Change::new(local, 0, None, split.taken),
                Change::new(remote, 0, whole.clone(), split.remainder),
                |_, _| true
            ),
            Err(Error::InvalidTransfer)
        );
        transfer(
            game,
            through_wire(Change::new(local, 0, None, whole.clone())),
            through_wire(Change::new(remote, 0, whole, None)),
            |_, _| true,
        )
        .unwrap();
        let moved = local.item_slot(game, 0).unwrap().unwrap();
        assert_eq!(mod_api::__private::item_stack_nested(&moved)[0].raw(), 43);
        assert_eq!(game.dim, Dim::Overworld);
    });
}

#[test]
#[ignore = "daily"]
fn a_cell_payload_joins_the_local_debit_and_veto() {
    const NAME: &str =
        "game::native_block_item_transfer_tests::a_cell_payload_joins_the_local_debit_and_veto";
    bridge(NAME, |game, local, remote| {
        let paper = |stock| {
            let mut stack = ItemStack::new("minecraft:paper", 1);
            stack.data_mut().set_other(
                "minecraft:custom_data",
                Some(Tag::compound([("stock", Tag::Int(stock))])),
            );
            stack
        };
        let cell = |stock| Some(paper(stock).try_into_api().unwrap());
        let world = game.levels.parked_world_mut_of(NETHER).unwrap();
        let BlockEntity::Mod(holder) = world.block_entities.get_mut(&KEY).unwrap() else {
            panic!()
        };
        holder.items[0] = Some(paper(9));
        let left = Change::new(local, 0, None, diamonds(3));
        let right = Change::new(remote, 0, cell(9), cell(6));
        let veto = transfer(game, left.clone(), right.clone(), |host, tx| {
            assert!(charge(host, tx));
            assert_eq!(local.set_item_slot(host, tx, 1, diamonds(1)), Ok(true));
            false
        });
        assert_eq!(veto, Err(Error::Refused));
        assert_eq!(held(game), 20);
        assert_eq!(local.item_slot(game, 0), Ok(None));
        assert_eq!(local.item_slot(game, 1), Ok(None));
        assert_eq!(remote.item_slot(game, 0), Ok(cell(9)));
        assert!(game.world.modified.is_empty());
        assert!(
            game.levels
                .parked_world_of(NETHER)
                .unwrap()
                .modified
                .is_empty()
        );
        let changed = transfer(game, left.clone(), right.clone(), |host, tx| {
            assert_eq!(local.set_item_slot(host, tx, 0, diamonds(1)), Ok(true));
            charge(host, tx)
        });
        assert_eq!(changed, Err(Error::Changed));
        assert_eq!(held(game), 20);
        assert_eq!(local.item_slot(game, 0), Ok(None));
        transfer(game, left, right, charge).unwrap();
        assert_eq!(held(game), 13);
        assert_eq!(local.item_slot(game, 0), Ok(diamonds(3)));
        assert_eq!(remote.item_slot(game, 0), Ok(cell(6)));
    });
}

#[test]
#[ignore = "daily"]
fn changed_replaced_and_unloaded_targets_refuse_without_loading() {
    const NAME: &str = "game::native_block_item_transfer_tests::changed_replaced_and_unloaded_targets_refuse_without_loading";
    bridge(NAME, |game, local, remote| {
        let left = Change::new(local, 0, None, diamonds(5));
        let right = Change::new(remote, 0, remote.item_slot(game, 0).unwrap(), None);
        let mut wrong_id = right.clone();
        mod_api::__private::set_item_stack_origin(
            wrong_id.expected.as_mut().unwrap(),
            StackId::from_raw(41),
        );
        assert_eq!(
            transfer(game, left.clone(), wrong_id, charge),
            Err(Error::Changed)
        );
        let world = game.levels.parked_world_mut_of(NETHER).unwrap();
        let old = world.block_entities.remove(&KEY).unwrap();
        world.block_entities.insert(KEY, old);
        assert_eq!(
            transfer(game, left.clone(), right.clone(), charge),
            Err(Error::Remote(SlotError::Stale))
        );
        let current = game.block_entity(game.level(NETHER).unwrap(), POS).unwrap();
        assert_eq!(current.item_slot(game, 0), Ok(diamonds(5)));
        let world = game.levels.parked_world_mut_of(NETHER).unwrap();
        world.unload_chunk((0, 0)).unwrap();
        let mut absent = right;
        absent.holder = current;
        assert_eq!(
            transfer(game, left, absent, charge),
            Err(Error::Remote(SlotError::Stale))
        );
        assert!(!game.levels.parked_world_of(NETHER).unwrap().loaded(1, 1));
        assert_eq!(held(game), 20);
        assert_eq!(local.item_slot(game, 0), Ok(None));
        assert!(game.world.modified.is_empty());
    });
}

#[test]
#[ignore = "daily"]
fn bounded_transfer_checks_both_layouts_and_conserves_physical_items() {
    const NAME: &str = "game::native_block_item_transfer_tests::bounded_transfer_checks_both_layouts_and_conserves_physical_items";
    bridge(NAME, |game, local, remote| {
        let left = Change::new(local, 0, None, diamonds(5));
        let right = Change::new(remote, 0, remote.item_slot(game, 0).unwrap(), None);
        let mut too_many = left.clone();
        too_many.replacement = diamonds(6);
        assert_eq!(
            transfer(game, too_many, right.clone(), charge),
            Err(Error::InvalidTransfer)
        );
        let mut other = right.clone();
        other.holder = local;
        assert_eq!(
            transfer(game, left.clone(), other, charge),
            Err(Error::WrongLevels)
        );
        (game as &mut dyn ServerHost)
            .transaction(|host, _| {
                assert_eq!(
                    transfer(host, left.clone(), right.clone(), charge),
                    Err(Error::Busy)
                );
                Ok::<_, ()>(())
            })
            .unwrap();
        let mut bad_index = right.clone();
        bad_index.slot = 2;
        assert_eq!(
            transfer(game, left.clone(), bad_index, charge),
            Err(Error::Remote(SlotError::SlotOutOfBounds {
                slot: 2,
                slots: 2
            }))
        );
        game.world.set_container_stack_limit(KEY, 4);
        assert_eq!(
            transfer(game, left.clone(), right.clone(), charge),
            Err(Error::Local(SlotError::StackTooLarge {
                count: 5,
                limit: 4
            }))
        );
        game.world.set_container_stack_limit(KEY, 64);
        transfer(game, left, right, charge).unwrap();
        let here = local.item_slot(game, 0).unwrap();
        assert_eq!(
            mod_api::__private::item_stack_origin(here.as_ref().unwrap()).raw(),
            42
        );
        game.levels
            .parked_world_mut_of(NETHER)
            .unwrap()
            .set_container_stack_limit(KEY, 3);
        assert_eq!(
            transfer(
                game,
                Change::new(local, 0, here, None),
                Change::new(remote, 1, None, diamonds(5)),
                charge
            ),
            Err(Error::Remote(SlotError::StackTooLarge {
                count: 5,
                limit: 3
            }))
        );
        assert_eq!(held(game), 13);
        assert_eq!(local.item_slot(game, 0), Ok(diamonds(5)));
        assert_eq!(remote.item_slot(game, 0), Ok(None));
        assert_eq!(remote.item_slot(game, 1), Ok(None));
    });
}

#[test]
#[ignore = "daily"]
fn a_menu_refusal_after_the_local_write_aborts_both_slots_and_the_debit() {
    use super::native_menu_places::tests::held_slot;
    use super::native_menu_places_tests::{rejecting_menu, with_processing_game};
    with_processing_game(|game| {
        let (local, remote) = install_bridge(game);
        rejecting_menu(game);
        let stack = remote.item_slot(game, 0).unwrap();
        let left = Change::new(local, 0, None, stack.clone());
        let right = Change::new(remote, 0, stack.clone(), None);
        let stone = mod_api::__private::item_key("minecraft:stone").unwrap();
        let item = mod_api::ItemResource::of(&Stack::of(stone));
        let result = transfer(game, left, right, |host, tx| {
            assert_eq!(held_slot(0).insert(host, tx, &item, 1), 1);
            charge(host, tx)
        });
        assert_eq!(result, Err(Error::Refused));
        assert_eq!(held_slot(0).amount(game), 0);
        assert_eq!(local.item_slot(game, 0), Ok(None));
        assert_eq!(remote.item_slot(game, 0), Ok(stack));
        assert_eq!(held(game), 20);
    });
}

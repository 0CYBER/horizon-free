use super::*;
use crate::game::game_tests::tests::server_game;
use horizon_client::containers::ChiseledBookshelf;

/// `ChiseledBookShelfBlockEntity.canTakeItem`: a hopper takes a book only
/// when it has a free slot or a matching stack with room.
#[test]
#[ignore = "daily"]
fn a_full_hopper_cannot_take_a_book_from_a_chiseled_shelf() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    let shelf_pos = (2, 4, 3);
    let hopper_pos = (2, 5, 3);
    let shelf_state = game
        .pack
        .assets
        .registry
        .default_state("minecraft:chiseled_bookshelf")
        .unwrap();
    let hopper_state = game
        .pack
        .assets
        .registry
        .default_state("minecraft:hopper")
        .unwrap();
    game.world
        .set(shelf_pos.0, shelf_pos.1, shelf_pos.2, shelf_state)
        .unwrap();
    game.world
        .set(hopper_pos.0, hopper_pos.1, hopper_pos.2, hopper_state)
        .unwrap();
    let book = ItemStack::new("minecraft:book", 1);
    let mut shelf = ChiseledBookshelf::default();
    shelf.items[0] = Some(book.clone());
    game.world
        .block_entities
        .insert(shelf_pos, BlockEntity::ChiseledBookshelf(Box::new(shelf)));
    let stone = ItemStack::new("minecraft:stone", 64);
    game.world
        .block_entities
        .insert(hopper_pos, BlockEntity::Chest(vec![Some(stone.clone()); 5]));
    let shelf_view = game.containers().view(shelf_pos, false).expect("shelf");
    let full_hopper = game.containers().view(hopper_pos, false).expect("hopper");
    assert!(
        !game
            .containers()
            .can_take_into(&shelf_view, 0, &book, Direction::Down, &full_hopper),
        "a full hopper takes no book"
    );
    game.world
        .block_entities
        .insert(hopper_pos, BlockEntity::Chest(vec![None; 5]));
    let empty_hopper = game.containers().view(hopper_pos, false).expect("hopper");
    assert!(
        game.containers()
            .can_take_into(&shelf_view, 0, &book, Direction::Down, &empty_hopper),
        "an empty hopper takes the book"
    );
}

/// `AbstractFurnaceBlockEntity.canTakeItemThroughFace`: the bottom face takes from the fuel
/// slot what `#minecraft:furnace_fuel_bottom_takeable` holds, as a data pack leaves it.
#[test]
#[ignore = "daily"]
fn furnace_bottom_takes_fuel_by_the_takeable_tag() {
    let mut resources = None;
    let game = server_game(&mut resources);
    let tag = "minecraft:furnace_fuel_bottom_takeable";
    let furnace = View {
        parts: Parts::One(((0, 64, 0), 3)),
        kind: Kind::Furnace,
        container: None,
    };
    let bucket = ItemStack::new("minecraft:bucket", 1);
    let water = ItemStack::new("minecraft:water_bucket", 1);
    let coal = ItemStack::new("minecraft:coal", 1);
    let takes = |items: &Items, stack: &ItemStack, slot: usize, face: Direction| {
        Containers {
            world: &game.world,
            behaviours: game.res.behaviours(),
            items,
            loop_context: &game.loop_context,
            registry: &game.pack.assets.registry,
            brewing: None,
            mobs: &[],
        }
        .can_take(&furnace, slot, stack, face)
    };
    let vanilla = game.items();
    assert!(takes(vanilla, &bucket, 1, Direction::Down));
    assert!(takes(vanilla, &water, 1, Direction::Down));
    assert!(!takes(vanilla, &coal, 1, Direction::Down));
    assert!(
        takes(vanilla, &coal, 1, Direction::North),
        "a side takes anything"
    );
    assert!(
        takes(vanilla, &coal, 0, Direction::Down),
        "the input is not the fuel slot"
    );
    // A data pack that swaps the buckets for coal.
    let mut edited = vanilla.clone();
    edited.item_tags.insert(
        tag.to_owned(),
        std::collections::HashSet::from(["minecraft:coal".to_owned()]),
    );
    assert!(takes(&edited, &coal, 1, Direction::Down));
    assert!(!takes(&edited, &bucket, 1, Direction::Down));
    assert!(!takes(&edited, &water, 1, Direction::Down));
}

/// A non-container block entity above a hopper (such as a sign holding lava)
/// has no slots, so `view` returns `None`. The hopper does not treat it as a
/// container, allowing item entities resting on the rim to be picked up.
#[test]
#[ignore = "daily"]
fn non_container_block_entity_above_hopper_does_not_block_item_suction() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    let hopper_pos = (2, 4, 3);
    let sign_pos = (2, 5, 3);
    let hopper_state = game
        .pack
        .assets
        .registry
        .default_state("minecraft:hopper")
        .unwrap();
    let sign_state = game
        .pack
        .assets
        .registry
        .default_state("minecraft:oak_sign")
        .unwrap();
    game.world
        .set(hopper_pos.0, hopper_pos.1, hopper_pos.2, hopper_state)
        .unwrap();
    game.world
        .set(sign_pos.0, sign_pos.1, sign_pos.2, sign_state)
        .unwrap();
    game.world
        .block_entities
        .insert(hopper_pos, BlockEntity::Chest(vec![None; 5]));
    game.world
        .block_entities
        .insert(sign_pos, BlockEntity::Sign(Default::default()));

    assert!(
        game.containers().view(sign_pos, false).is_none(),
        "a sign is not a container"
    );
    assert!(
        game.containers().hopper_insertion_view(sign_pos).is_none(),
        "a sign has no hopper insertion view"
    );
    let hopper_view = game
        .containers()
        .view(hopper_pos, false)
        .expect("hopper view");
    assert!(
        game.suck_from_container(sign_pos, [2.5, 5.5, 3.5], &hopper_view)
            .is_none(),
        "suck_from_container returns None so hopper falls through to suck_item_entities"
    );
}

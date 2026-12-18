//! Filled buckets and cauldrons count as "Times Used": `BucketItem.use`
//! awards `Stats.ITEM_USED` once a filled bucket emptied into the world, and
//! `CauldronInteractions`' bucket and bottle interactions award it next to
//! their own cauldron statistic (washing a shulker box does not).
use super::*;
use crate::game::{Hit, game_tests::tests::server_game};
use horizon_client::items::ItemStack;

const POS: [i32; 3] = [2, 4, 3];

/// A local server game with `state` at `POS`, holding `held`, the click
/// forced onto the block's top.
fn cauldron_game<'a>(
    resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>,
    state: &str,
    level: Option<u8>,
    held: ItemStack,
) -> Game<'a> {
    let mut game = server_game(resources);
    game.creative = false;
    game.player = Some(
        horizon_client::motion::PlayerMotion::new(
            game.motion,
            horizon_core::geometry::Vec3::new(2.5, 4.0, 2.5),
        )
        .unwrap(),
    );
    let block = game
        .pack
        .assets
        .registry
        .resolve(&horizon_world::chunk::BlockState {
            name: state.to_owned(),
            properties: level
                .map(|level| ("level".to_owned(), level.to_string()))
                .into_iter()
                .collect(),
        })
        .unwrap();
    game.world.set(POS[0], POS[1], POS[2], block).unwrap();
    *game.held_mut() = Some(held);
    game.forced_hit = Some(Hit {
        pos: POS,
        inside: false,
        face: [0, 1, 0],
        point: [
            f64::from(POS[0]) + 0.5,
            f64::from(POS[1]) + 1.0,
            f64::from(POS[2]) + 0.5,
        ],
    });
    game
}

/// The held item's id.
fn hand<'a>(game: &'a Game<'_>) -> &'a str {
    game.held().map_or("", |stack| &stack.item)
}

/// `BucketItem.use`: pouring a water bucket onto a block empties it into the
/// block above, and that use counts as one `used.water_bucket`.
#[test]
#[ignore = "daily"]
fn emptying_a_filled_bucket_counts_as_used() {
    let mut resources = None;
    let mut game = cauldron_game(
        &mut resources,
        "minecraft:stone",
        None,
        ItemStack::new("minecraft:water_bucket", 1),
    );
    let hit = game.forced_hit.unwrap();
    assert!(game.use_hand(Some(&hit)).unwrap(), "the bucket empties");
    let poured = game
        .pack
        .assets
        .registry
        .state(game.world.block(POS[0], POS[1] + 1, POS[2]))
        .map(|state| state.name.as_str());
    assert_eq!(poured, Some("minecraft:water"), "the water went above");
    assert_eq!(hand(&game), "minecraft:bucket", "the bucket came back");
    assert_eq!(game.stats.get("used", "minecraft:water_bucket"), 1);
    // A second pour is a second use.
    *game.held_mut() = Some(ItemStack::new("minecraft:water_bucket", 1));
    assert!(game.use_hand(Some(&hit)).unwrap());
    assert_eq!(game.stats.get("used", "minecraft:water_bucket"), 2);
}

/// `CauldronInteractions.emptyBucket`: pouring a bucket into an empty
/// cauldron earns `fill_cauldron` and `used.water_bucket` together.
#[test]
#[ignore = "daily"]
fn pouring_a_bucket_into_a_cauldron_counts_both() {
    let mut resources = None;
    let mut game = cauldron_game(
        &mut resources,
        "minecraft:cauldron",
        None,
        ItemStack::new("minecraft:water_bucket", 1),
    );
    let hit = game.forced_hit.unwrap();
    assert!(game.use_hand(Some(&hit)).unwrap(), "the cauldron takes it");
    assert_eq!(hand(&game), "minecraft:bucket", "the bucket came back");
    assert_eq!(game.stats.get("custom", "minecraft:fill_cauldron"), 1);
    assert_eq!(game.stats.get("used", "minecraft:water_bucket"), 1);
}

/// `CauldronInteractions.fillBucket`: a bucket dipped into a full water
/// cauldron earns `use_cauldron` and `used.bucket` together.
#[test]
#[ignore = "daily"]
fn filling_a_bucket_from_a_cauldron_counts_both() {
    let mut resources = None;
    let mut game = cauldron_game(
        &mut resources,
        "minecraft:water_cauldron",
        Some(3),
        ItemStack::new("minecraft:bucket", 1),
    );
    let hit = game.forced_hit.unwrap();
    assert!(game.use_hand(Some(&hit)).unwrap(), "the cauldron takes it");
    assert_eq!(hand(&game), "minecraft:water_bucket", "the bucket filled");
    assert_eq!(game.stats.get("custom", "minecraft:use_cauldron"), 1);
    assert_eq!(game.stats.get("used", "minecraft:bucket"), 1);
}

/// `WATER.put(GLASS_BOTTLE, ...)`: the bottle counts as used too.
#[test]
#[ignore = "daily"]
fn a_glass_bottle_used_on_a_cauldron_counts_as_used() {
    let mut resources = None;
    let mut game = cauldron_game(
        &mut resources,
        "minecraft:water_cauldron",
        Some(3),
        ItemStack::new("minecraft:glass_bottle", 1),
    );
    let hit = game.forced_hit.unwrap();
    assert!(game.use_hand(Some(&hit)).unwrap(), "the cauldron takes it");
    assert_eq!(hand(&game), "minecraft:potion", "the bottle filled");
    assert_eq!(game.stats.get("custom", "minecraft:use_cauldron"), 1);
    assert_eq!(game.stats.get("used", "minecraft:glass_bottle"), 1);
}

/// `EMPTY.put(POTION, ...)`: a water potion counts as used too.
#[test]
#[ignore = "daily"]
fn a_water_potion_used_on_a_cauldron_counts_as_used() {
    let mut resources = None;
    let mut game = cauldron_game(
        &mut resources,
        "minecraft:cauldron",
        None,
        ItemStack::new("minecraft:potion", 1).with_potion("minecraft:water"),
    );
    let hit = game.forced_hit.unwrap();
    assert!(game.use_hand(Some(&hit)).unwrap(), "the cauldron takes it");
    assert_eq!(hand(&game), "minecraft:glass_bottle", "the potion emptied");
    assert_eq!(game.stats.get("custom", "minecraft:use_cauldron"), 1);
    assert_eq!(game.stats.get("used", "minecraft:potion"), 1);
}

/// `shulkerBoxInteraction`: washing one earns `clean_shulker_box` alone.
#[test]
#[ignore = "daily"]
fn washing_a_shulker_box_is_not_an_item_used() {
    let mut resources = None;
    let mut game = cauldron_game(
        &mut resources,
        "minecraft:water_cauldron",
        Some(3),
        ItemStack::new("minecraft:white_shulker_box", 1),
    );
    let hit = game.forced_hit.unwrap();
    assert!(game.use_hand(Some(&hit)).unwrap(), "the cauldron takes it");
    assert_eq!(hand(&game), "minecraft:shulker_box", "the box washed");
    assert_eq!(game.stats.get("custom", "minecraft:clean_shulker_box"), 1);
    assert_eq!(game.stats.get("used", "minecraft:white_shulker_box"), 0);
}

/// `ItemUtils.createFilledResult` in creative: the bottle is kept, and the
/// filled copy is added only when the inventory carries none like it
/// (`Inventory.contains`: same item and components). A water bottle already
/// carried matches; a different potion does not.
#[test]
#[ignore = "daily"]
fn a_creative_bottle_fill_adds_a_copy_only_when_none_is_carried() {
    use horizon_client::chunk::Chunk;
    use horizon_core::position::ChunkPos;

    let water_bottle = || ItemStack::new("minecraft:potion", 1).with_potion("minecraft:water");
    let carried = |game: &Game<'_>| {
        game.inventory
            .iter()
            .flatten()
            .chain(game.offhand.iter())
            .chain(game.armor.iter().flatten())
            .filter(|s| s.same_item_same_components(&water_bottle()))
            .map(|s| s.count)
            .sum::<u32>()
    };
    let fill = |resources: &mut Option<std::sync::Arc<crate::game::Resources>>, already: Option<ItemStack>| {
        let mut game = server_game(resources);
        game.build_registries();
        game.world
            .chunks
            .insert((0, 0), std::sync::Arc::new(Chunk::empty(0, 0)));
        game.block_ticks.add_empty_chunk(ChunkPos::new(0, 0)).unwrap();
        game.player = Some(
            horizon_client::motion::PlayerMotion::new(
                game.motion,
                horizon_core::geometry::Vec3::new(8.5, 101.0, 8.5),
            )
            .unwrap(),
        );
        game.selected = 0;
        game.set_mode_id(0);
        game.creative = true;
        let water = game
            .pack
            .assets
            .registry
            .default_state("minecraft:water")
            .unwrap();
        game.world.set(8, 100, 8, water).unwrap();
        game.pitch = 90.0;
        game.inventory.fill(None);
        game.inventory[0] = Some(ItemStack::new("minecraft:glass_bottle", 1));
        if let Some(stack) = already {
            game.inventory[1] = Some(stack);
        }
        let bottle = game.held().unwrap().clone();
        assert!(game.use_potion_item(&bottle).unwrap(), "the bottle fills");
        assert_eq!(
            game.held().map(|s| (s.item.as_ref(), s.count)),
            Some(("minecraft:glass_bottle", 1)),
            "creative keeps its bottle"
        );
        carried(&game)
    };

    let mut resources = None;
    assert_eq!(
        fill(&mut resources, None),
        1,
        "carrying no water bottle: the filled copy is added"
    );
    assert_eq!(
        fill(&mut resources, Some(water_bottle())),
        1,
        "already carrying one: no second copy is added"
    );
    assert_eq!(
        fill(
            &mut resources,
            Some(ItemStack::new("minecraft:potion", 1).with_potion("minecraft:healing")),
        ),
        1,
        "a different potion is not a match: the water bottle is added"
    );
}

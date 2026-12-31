use super::{Containers, Kind, Parts, View};
use horizon_client::{brewing::Brewing, containers::BlockEntity, items::ItemStack};
use std::collections::HashSet;

/// A one-item slot answers its capacity as if empty (NeoForge's `getCapacityAsLong`), so a
/// write may swap what it holds, while it takes nothing more now: a jukebox's disc, a
/// chiseled bookshelf's book and a brewing stand's bottle.
#[test]
fn a_full_one_item_slot_still_has_room_for_a_replacement() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/horizon-client")
        .join(horizon_core::VANILLA_VERSION);
    if !root.join("block-behaviours.json").exists() {
        return;
    }
    let assets = horizon_client::assets::Assets::load(&root).unwrap();
    let registry = &assets.registry;
    let facts = horizon_client::blocks::BlockFacts::load(&root, registry).unwrap();
    let overlay = &horizon_world::loot::PackOverlay::NONE;
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    let items =
        horizon_client::items::Items::load(&root, registry, &facts, overlay, &defaults).unwrap();
    let behaviours = horizon_world::level::Behaviours::load(registry, &root).unwrap();
    let brewing = Brewing {
        recipes: Vec::new(),
        reagents: HashSet::new(),
        inputs: HashSet::from(["minecraft:potion".to_owned()]),
    };
    let air = registry.default_state("minecraft:air").unwrap();
    let mut world = horizon_client::world::World::new(air, 0);
    let cases = [
        (
            "minecraft:jukebox",
            Kind::Jukebox,
            1,
            "minecraft:music_disc_cat",
            "minecraft:music_disc_13",
        ),
        (
            "minecraft:chiseled_bookshelf",
            Kind::Bookshelf,
            6,
            "minecraft:book",
            "minecraft:enchanted_book",
        ),
        (
            "minecraft:brewing_stand",
            Kind::Brewing,
            5,
            "minecraft:potion",
            "minecraft:potion",
        ),
    ];
    for (x, &(block, _, _, held, _)) in (0..).zip(&cases) {
        let mut entity = BlockEntity::for_block(block).unwrap();
        entity.slots_mut()[0] = Some(ItemStack::new(held, 1));
        world.block_entities.insert((x, 64, 0), entity);
    }
    let c = Containers {
        mobs: &[],
        world: &world,
        behaviours: &behaviours,
        items: &items,
        loop_context: &crate::game::test_server_load()
            .loop_context(horizon_world::native_load_context::LoopSide::Server, []),
        registry,
        brewing: Some(&brewing),
    };
    for (x, &(block, kind, len, _, offered)) in (0..).zip(&cases) {
        let view = View {
            parts: Parts::One(((x, 64, 0), len)),
            kind,
            container: None,
        };
        let offered = ItemStack::new(offered, 1);
        assert_eq!(c.capacity(&view, 0, &offered), 1, "{block}");
        assert_eq!(c.fits(&view, 0, &offered), 0, "{block}");
        assert_eq!(
            c.capacity(&view, 0, &ItemStack::new("minecraft:stick", 1)),
            0,
            "{block}"
        );
    }
}

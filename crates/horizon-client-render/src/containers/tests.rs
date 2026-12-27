use super::*;
use horizon_core::random::{LegacyRandom, RandomSource};

#[test]
fn stock_item_factories_construct_the_slots_their_type_coverage_promises() {
    for (block, slots) in [
        ("minecraft:chest", 27),
        ("minecraft:trapped_chest", 27),
        ("minecraft:oxidized_copper_chest", 27),
        ("minecraft:barrel", 27),
        ("minecraft:ender_chest", 27),
        ("minecraft:red_shulker_box", 27),
        ("minecraft:dispenser", 9),
        ("minecraft:dropper", 9),
        ("minecraft:hopper", 5),
        ("minecraft:furnace", 3),
        ("minecraft:blast_furnace", 3),
        ("minecraft:smoker", 3),
        ("minecraft:crafter", 9),
        ("minecraft:brewing_stand", 5),
        ("minecraft:jukebox", 1),
        ("minecraft:chiseled_bookshelf", 6),
        ("minecraft:oak_shelf", 3),
    ] {
        let factory = StockItemContainer::for_factory(block).unwrap();
        assert_eq!(factory.build().slots().len(), slots, "{block}");
        assert_eq!(
            BlockEntity::for_factory(block).unwrap().slots().len(),
            slots,
            "{block}"
        );
    }
    for block in [
        "minecraft:stone",
        "minecraft:composter",
        "minecraft:campfire",
        "minecraft:decorated_pot",
        "minecraft:lectern",
        "minecraft:beehive",
        "minecraft:suspicious_sand",
    ] {
        assert!(StockItemContainer::for_factory(block).is_none(), "{block}");
        assert!(
            BlockEntity::for_factory(block).is_none_or(|entity| entity.slots().is_empty()),
            "{block}"
        );
    }
}

/// A saved shelf tag carries the type id `minecraft:shelf`, shared by
/// every wood shelf block; decoding it reads that id as the factory
/// name (as a sign's does), so the type id itself builds a shelf.
#[test]
fn a_shelf_type_id_builds_a_shelf_entity() {
    let entity = BlockEntity::for_block("minecraft:shelf").expect("shelf type id");
    assert!(matches!(entity, BlockEntity::Shelf(_)));
    assert_eq!(entity.id(), "minecraft:shelf");
    assert_eq!(entity.slots().len(), 3);
    assert!(entity.fits("minecraft:oak_shelf"));
    assert!(entity.fits("minecraft:shelf"));
    // Poplar is the thirteenth vanilla wood (`BlockEntityTypes.SHELF`).
    let poplar = BlockEntity::for_block("minecraft:poplar_shelf").expect("poplar shelf block");
    assert!(matches!(poplar, BlockEntity::Shelf(_)));
    assert!(poplar.fits("minecraft:poplar_shelf"));
}

/// A mod block templated on a vanilla chest or shulker box inherits the
/// stock title, menu, slot count, chest pairing and shulker handling of
/// its template, through the one resolver.
#[test]
fn a_templated_mod_block_inherits_its_vanilla_container_template() {
    let chest = StockContainer::for_block("mymod:crate", Some("minecraft:chest")).unwrap();
    assert_eq!(chest.title_key, Some("container.chest"));
    assert_eq!(chest.menu_type, Some("minecraft:generic_9x3"));
    assert_eq!(chest.slots, Some(27));
    assert!(chest.chest_pairing);
    assert!(!chest.shulker_box);

    let copper =
        StockContainer::for_block("mymod:bin", Some("minecraft:waxed_oxidized_copper_chest"))
            .unwrap();
    assert_eq!(copper.title_key, Some("container.chest"));
    assert_eq!(copper.menu_type, Some("minecraft:generic_9x3"));
    assert_eq!(copper.slots, Some(27));
    assert!(copper.chest_pairing);

    let shulker =
        StockContainer::for_block("mymod:box", Some("minecraft:red_shulker_box")).unwrap();
    assert_eq!(shulker.title_key, Some("container.shulkerBox"));
    assert_eq!(shulker.menu_type, Some("minecraft:shulker_box"));
    assert_eq!(shulker.slots, Some(27));
    assert!(!shulker.chest_pairing);
    assert!(shulker.shulker_box);
}

/// A mod block whose id merely ends like a vanilla container's, with no
/// (valid) template, gets no stock container behaviour at all.
#[test]
fn a_mod_block_ending_like_a_vanilla_container_gets_no_stock_behaviour() {
    for block in [
        "mymod:copper_chest",
        "mymod:oxidized_copper_chest",
        "mymod:shulker_box",
        "mymod:red_shulker_box",
    ] {
        assert_eq!(StockContainer::for_block(block, None), None, "{block}");
        assert!(!is_chest_block(block), "{block}");
        assert!(!is_shulker_block(block), "{block}");
        assert_eq!(default_name_key(block), None, "{block}");
        assert_eq!(block_menu_type(block), None, "{block}");
        assert_eq!(container_size(block), None, "{block}");
        assert!(StockItemContainer::for_factory(block).is_none(), "{block}");
    }
    // The vanilla blocks themselves keep theirs.
    assert!(is_chest_block("minecraft:oxidized_copper_chest"));
    assert_eq!(
        default_name_key("minecraft:oxidized_copper_chest"),
        Some("container.chest")
    );
    assert_eq!(
        block_menu_type("minecraft:red_shulker_box"),
        Some("minecraft:shulker_box")
    );
    assert!(is_shulker_block("minecraft:red_shulker_box"));
    assert_eq!(container_size("minecraft:red_shulker_box"), Some(27));
    // A fake vanilla shelf is not a shelf factory either.
    assert!(StockItemContainer::for_factory("minecraft:fake_shelf").is_none());
    assert!(StockItemContainer::for_factory("mymod:oak_shelf").is_none());
}

/// A template that is not a vanilla container template — another
/// namespace, a non-container vanilla block, or a malformed id — is
/// rejected, so it confers no stock behaviour.
#[test]
fn a_non_vanilla_or_non_container_template_is_rejected() {
    for template in [
        "mymod:chest",
        "other:shulker_box",
        "minecraft:stone",
        "minecraft:copper_chest_block",
        "minecraft:foo:shulker_box",
        "minecraft:fake_copper_chest",
        "minecraft:fake_shulker_box",
        "minecraft:notacolor_shulker_box",
        "chest",
        "",
    ] {
        assert_eq!(
            StockContainer::for_block("mymod:crate", Some(template)),
            None,
            "{template}"
        );
    }
}

/// a client that isn't Horizon's is sent vanilla's menu types only.
#[test]
fn a_mod_menu_type_reaches_horizon_clients_only() {
    assert!(menu_reaches("horizon", "ruby:press"));
    assert!(!menu_reaches("vanilla", "ruby:press"));
    assert!(!menu_reaches("fabric", "ruby:press"));
    assert!(menu_reaches("vanilla", "minecraft:generic_9x3"));
}

/// `SkullSkin::of` decodes the profile patch with vanilla's per-field
/// drop and carries the model beside the texture: a malformed texture
/// never takes a valid `wide` model with it.
#[test]
fn a_skull_skin_decodes_its_patch_field_by_field() {
    use horizon_core::nbt::Tag;
    let string = |s: &str| Tag::String(s.into());
    let good = Tag::compound([
        ("name", string("Notch")),
        ("texture", string("minecraft:entity/player/steve")),
        ("model", string("wide")),
    ]);
    let skin = SkullSkin::of(&good);
    assert_eq!(
        skin.texture.as_deref(),
        Some("minecraft:entity/player/steve")
    );
    assert_eq!(skin.slim, Some(false));
    let bad = Tag::compound([
        ("texture", string("minecraft:Bad Path")),
        ("model", string("wide")),
    ]);
    let skin = SkullSkin::of(&bad);
    assert_eq!(skin.texture, None);
    assert_eq!(skin.slim, Some(false));
    let bad_model = Tag::compound([
        ("texture", string("minecraft:entity/player/steve")),
        ("model", string("default")),
    ]);
    let skin = SkullSkin::of(&bad_model);
    assert_eq!(
        skin.texture.as_deref(),
        Some("minecraft:entity/player/steve")
    );
    assert_eq!(skin.slim, None);
}

/// The campfire sleeps while `idle`, so the tick its block runs (`cook_tick` lit,
/// `cooldown_tick` unlit) must change nothing then, and must change an awake one.
#[test]
fn an_idle_campfire_tick_changes_nothing() {
    let tick = |c: &mut Campfire, lit: bool| {
        if lit {
            !c.cook_tick().is_empty()
        } else {
            c.cooldown_tick()
        }
    };
    let empty = Campfire::default();
    let mut food = Campfire::default();
    assert!(food.place_food(&mut ItemStack::new("minecraft:beef", 1), 600));
    let mut warm = food.clone();
    warm.cook_tick();
    let mut cooled = warm.clone();
    while cooled.cooldown_tick() {}
    for (before, lit) in [
        (&empty, true),
        (&empty, false),
        (&food, false),
        (&cooled, false),
    ] {
        assert!(before.idle(lit), "{before:?} lit {lit}");
        let mut after = before.clone();
        assert!(!tick(&mut after, lit));
        assert_eq!(&after, before, "lit {lit}");
    }
    for (before, lit) in [(&food, true), (&warm, false)] {
        assert!(!before.idle(lit), "{before:?} lit {lit}");
        let mut after = before.clone();
        tick(&mut after, lit);
        assert_ne!(&after, before, "lit {lit}");
    }
}

#[test]
fn campfire_slots_take_food_cook_it_and_cool_down() {
    let mut c = Campfire::default();
    let mut beef = ItemStack::new("minecraft:beef", 2);
    // placeFood: the first free slot, one item, its recipe's time.
    assert!(c.place_food(&mut beef, 600));
    assert_eq!(beef.count, 1);
    assert_eq!(c.items[0].as_ref().map(|s| s.count), Some(1));
    assert_eq!((c.progress[0], c.total[0]), (0, 600));
    let mut fish = ItemStack::new("minecraft:cod", 1);
    assert!(c.place_food(&mut fish, 3));
    assert_eq!(c.items[1].as_ref().map(|s| &*s.item), Some("minecraft:cod"));
    // cookTick: the cod is done on its third tick, the beef keeps cooking.
    assert!(c.cook_tick().is_empty());
    assert!(c.cook_tick().is_empty());
    let done = c.cook_tick();
    assert_eq!(done.len(), 1);
    assert_eq!((done[0].0, &*done[0].1.item), (1, "minecraft:cod"));
    assert!(c.items[1].is_none());
    assert_eq!(c.progress[0], 3);
    // cooldownTick: two a tick, never below zero.
    assert!(c.cooldown_tick());
    assert_eq!(c.progress[0], 1);
    assert!(c.cooldown_tick());
    assert_eq!(c.progress[0], 0);
    // Full: four slots, no fifth.
    for _ in 0..3 {
        let mut more = ItemStack::new("minecraft:potato", 1);
        assert!(c.place_food(&mut more, 600));
    }
    let mut fifth = ItemStack::new("minecraft:potato", 1);
    assert!(!c.place_food(&mut fifth, 600));
    assert_eq!(fifth.count, 1);
}

/// `JukeboxBlockEntity`'s single slot is a `Container` slot, so a hopper
/// (`HopperBlockEntity.getContainerAt`) can reach the disc in it.
#[test]
fn a_jukebox_offers_its_record_as_its_one_container_slot() {
    let mut entity = BlockEntity::Jukebox(Jukebox::default());
    assert_eq!(entity.slots().len(), 1);
    assert!(entity.slots()[0].is_none(), "empty until a disc lands");
    let disc = ItemStack::new("minecraft:cat", 1);
    entity.slots_mut()[0] = Some(disc.clone());
    let slots = entity.slots();
    assert_eq!(slots[0].as_ref().map(|s| &*s.item), Some("minecraft:cat"));
    match &entity {
        BlockEntity::Jukebox(j) => {
            assert_eq!(j.record().map(|s| &*s.item), Some("minecraft:cat"));
        }
        _ => panic!("a jukebox"),
    }
    assert_eq!(entity.contents().len(), 1);
}

/// A placed jukebox gets its block entity (`JukeboxBlock.newBlockEntity`),
/// so the item's block entity data lands somewhere and the box can hold a
/// disc without a player putting one in.
#[test]
fn a_placed_jukebox_starts_as_an_empty_jukebox_entity() {
    let entity = BlockEntity::for_block("minecraft:jukebox").expect("a jukebox");
    assert_eq!(entity.id(), "minecraft:jukebox");
    assert!(matches!(entity, BlockEntity::Jukebox(_)));
    assert_eq!(entity.slots().len(), 1);
    assert!(entity.slots()[0].is_none());
    // Another block's name is not a jukebox.
    assert!(BlockEntity::for_block("minecraft:stone").is_none());
}

/// A whole amount pays itself without a draw; a fraction is a chance of one more.
#[test]
fn create_experience_rounds_the_fraction_by_chance() {
    let mut random = LegacyRandom::new(7);
    let mut untouched = LegacyRandom::new(7);
    assert_eq!(create_experience(4, 0.5, &mut random), 2);
    assert_eq!(create_experience(3, 0.0, &mut random), 0);
    assert_eq!(random.next_long(), untouched.next_long());
    let paid: u32 = (0..1000)
        .map(|_| create_experience(1, 0.35, &mut random))
        .sum();
    assert!((250..450).contains(&paid), "{paid}");
    assert!((0..100).all(|_| (1..=2).contains(&create_experience(1, 1.7, &mut random))));
}

/// An ender chest placed with /setblock gets its block entity (`EnderChestBlock.newBlockEntity`),
/// so `/data get block` answers with the entity and the chunk saves it.
#[test]
fn an_ender_chest_starts_as_a_block_entity() {
    let entity = BlockEntity::for_block("minecraft:ender_chest").expect("an ender chest");
    // `Chest` variant with 27 slots; `id()` reports the chest kind, block name comes from NBT.
    assert_eq!(entity.id(), "minecraft:chest");
    assert_eq!(entity.slots().len(), 27);
    assert!(entity.slots()[0].is_none());
    assert!(matches!(entity, BlockEntity::Chest(_)));
    // `fits`: an ender chest entity fits an ender chest block.
    assert!(entity.fits("minecraft:ender_chest"));
}

/// An end portal placed with /setblock gets its block entity (`EndPortalBlock.newBlockEntity`),
/// so `/data get block` answers with the entity and the chunk saves it.
#[test]
fn an_end_portal_starts_as_a_block_entity() {
    let entity = BlockEntity::for_block("minecraft:end_portal").expect("an end portal");
    assert_eq!(entity.id(), "minecraft:end_portal");
    assert_eq!(entity.slots().len(), 0);
    assert!(matches!(entity, BlockEntity::EndPortal));
    // `fits`: an end portal entity fits an end portal block.
    assert!(entity.fits("minecraft:end_portal"));
}

/// `StructureBlock.<init>` defaults `MODE` to `StructureMode.LOAD`, which
/// `StructureBlockEntity.<init>` copies into the block entity; explicit
/// block-state modes (`mode=save`, `mode=corner`) propagate as well.
#[test]
fn bare_structure_block_starts_in_load_mode() {
    let mut entity =
        BlockEntity::for_block("minecraft:structure_block").expect("structure block entity");
    let BlockEntity::StructureBlock(block) = &entity else {
        panic!("expected structure block entity");
    };
    assert_eq!(block.mode, crate::structure_block::StructureMode::Load);
    let saved = block.save();
    let mode = saved.iter().find(|(k, _)| *k == "mode").map(|(_, v)| v);
    assert_eq!(mode, Some(&horizon_core::nbt::Tag::String("LOAD".into())));

    entity.apply_state_mode(Some("save"));
    let BlockEntity::StructureBlock(block) = &entity else {
        panic!("expected structure block entity");
    };
    assert_eq!(block.mode, crate::structure_block::StructureMode::Save);
    let saved = block.save();
    let mode = saved.iter().find(|(k, _)| *k == "mode").map(|(_, v)| v);
    assert_eq!(mode, Some(&horizon_core::nbt::Tag::String("SAVE".into())));
}

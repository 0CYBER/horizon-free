//! `PlaceOnFluidBlockItem.use`: the lily pad aims at the block above the block
//! `BlockGetter.clip` meets with `ClipContext.Block.OUTLINE` and
//! `ClipContext.Fluid.SOURCE_ONLY`, whichever shape is nearer. In a kelp cell
//! that is the plant's outline (`GrowingPlantBlock.getShape`, a 9/16-high
//! column); in a seagrass cell, whose outline is empty, it is the fluid box
//! (`FlowingFluid.getShape`: the whole cell under the same fluid, 8/9 high with
//! air above). Either way the hit's block is the plant's cell, so the pad lands
//! in the air above it.
use crate::game::native_machines::tests::server_game;
use crate::game::{Game, GuestUse, Hit};
use horizon_client::command::args::GameMode;
use horizon_client::first_person::Hand;
use horizon_client::items::ItemStack;
use horizon_client::motion::PlayerMotion;
use horizon_core::geometry::Vec3;

/// `stack` in the main hand, clicked at `hit` as `Minecraft.startUseItem` does.
fn click(game: &mut Game<'_>, hit: Hit, stack: ItemStack) {
    game.using = None;
    game.cooldowns = Default::default();
    *game.held_mut() = Some(stack);
    game.forced_hit = Some(hit);
    game.with_player_actor(|g| g.use_hand(Some(&hit))).unwrap();
}

#[test]
#[ignore = "daily"]
fn a_lily_pad_places_on_the_water_above_a_kelp_plant() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.set_mode(GameMode::Survival);
    let registry = &game.pack.assets.registry;
    let sand = registry.default_state("minecraft:sand").unwrap();
    let kelp = registry.default_state("minecraft:kelp").unwrap();
    let kelp_plant = registry.default_state("minecraft:kelp_plant").unwrap();
    let pad = registry.default_state("minecraft:lily_pad").unwrap();
    // A kelp plant whose head is the top water cell, the player's eyes 3.62
    // above it looking straight down.
    game.world.set(0, 60, 0, sand).unwrap();
    game.world.set(0, 61, 0, kelp_plant).unwrap();
    game.world.set(0, 62, 0, kelp_plant).unwrap();
    game.world.set(0, 63, 0, kelp).unwrap();
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 66.0, 0.5)).unwrap());
    game.yaw = 0.0;
    game.pitch = 90.0;
    // The client's crosshair hit is the kelp cell itself (`Minecraft.pick`:
    // `Block.OUTLINE` and `Fluid.NONE`, the kelp's 9/16-high outline). The
    // item's `use` throws it away and casts its own SOURCE_ONLY ray, which must
    // meet that cell too and aim the pad at the air above it.
    let hit = Hit {
        pos: [0, 63, 0],
        face: [0, 1, 0],
        point: [0.5, 63.5625, 0.5],
        inside: false,
    };
    click(&mut game, hit, ItemStack::new("minecraft:lily_pad", 2));
    assert_eq!(
        game.world.block(0, 64, 0),
        pad,
        "no pad on the air cell above the kelp head"
    );
    assert_eq!(game.world.block(0, 63, 0), kelp, "the kelp head is gone");
    assert_eq!(
        game.held().map(|s| (s.item.to_string(), s.count)),
        Some(("minecraft:lily_pad".into(), 1)),
        "one pad was used"
    );
    // Nothing landed on the sea floor, which is where the ray used to stop.
    for y in 60..64 {
        assert_ne!(game.world.block(0, y, 0), pad, "a pad was placed at y={y}");
    }
}

/// `LilyPadBlock.mayPlaceOn` and `FrogspawnBlock.mayPlaceOn` ask for a source
/// at the block below, which a waterlogged stair, slab or leaves block is, so
/// both go on top of it. A dry one takes neither and nothing is used up.
#[test]
#[ignore = "daily"]
fn lily_pads_and_frogspawn_go_on_top_of_waterlogged_blocks() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.set_mode(GameMode::Survival);
    let registry = &game.pack.assets.registry.clone();
    let air = registry.default_state("minecraft:air").unwrap();
    let dirt = registry.default_state("minecraft:dirt").unwrap();
    game.world.set(0, 62, 0, dirt).unwrap();
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 66.0, 0.5)).unwrap());
    game.yaw = 0.0;
    game.pitch = 90.0;
    for item in ["minecraft:lily_pad", "minecraft:frogspawn"] {
        let plant = registry.default_state(item).unwrap();
        for (block, wet) in [
            ("minecraft:oak_stairs", true),
            ("minecraft:oak_slab", true),
            ("minecraft:oak_leaves", true),
            ("minecraft:oak_stairs", false),
        ] {
            let case = format!("{item} on {block}, waterlogged: {wet}");
            let default = registry.default_state(block).unwrap();
            let mut state = registry.state(default).unwrap().clone();
            state
                .properties
                .insert("waterlogged".into(), wet.to_string());
            let state = registry.resolve(&state).unwrap();
            game.world.set(0, 63, 0, state).unwrap();
            game.world.set(0, 64, 0, air).unwrap();
            game.forced_hit = None;
            let hit = game.pick().unwrap();
            assert_eq!(hit.pos, [0, 63, 0], "{case}: the crosshair");
            click(&mut game, hit, ItemStack::new(item, 2));
            let (above, left) = if wet { (plant, 1) } else { (air, 2) };
            assert_eq!(game.world.block(0, 64, 0), above, "{case}");
            assert_eq!(game.world.block(0, 63, 0), state, "{case}: it stays");
            assert_eq!(game.held().map(|s| s.count), Some(left), "{case}");
        }
    }
}

fn look_down(game: &mut Game<'_>, y: f64) {
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, y, 0.5)).unwrap());
    game.yaw = 0.0;
    game.pitch = 90.0;
}

/// The crosshair sees the floor, but only the second packet aims at the source.
/// `PlaceOnFluidBlockItem.use` calls `BlockItem.useOn` directly, so the stack's
/// adventure predicate on the floor does not gate that second use.
#[test]
#[ignore = "daily"]
fn fluid_placement_waits_for_the_item_use_packet() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    let registry = game.pack.assets.registry.clone();
    let stone = registry.default_state("minecraft:stone").unwrap();
    let water = registry.default_state("minecraft:water").unwrap();
    let air = registry.default_state("minecraft:air").unwrap();
    game.world.set(0, 62, 0, stone).unwrap();
    game.world.set(0, 63, 0, water).unwrap();
    look_down(&mut game, 65.0);
    for (mode, item) in [
        (GameMode::Survival, "minecraft:lily_pad"),
        (GameMode::Adventure, "minecraft:frogspawn"),
    ] {
        game.set_mode(mode);
        game.world.set(0, 64, 0, air).unwrap();
        *game.held_mut() = Some(ItemStack::new(item, 2));
        assert_eq!(game.pick().unwrap().pos, [0, 62, 0]);
        game.guest_use = Some(GuestUse::OnBlock(Hand::Main));
        assert_eq!(game.use_item().unwrap(), None, "{item} passes the floor");
        assert_eq!(game.world.block(0, 64, 0), air);
        assert_eq!(game.held().unwrap().count, 2);

        game.guest_use = Some(GuestUse::Item(Hand::Main));
        assert_eq!(game.use_item().unwrap(), Some(Hand::Main));
        assert_eq!(game.world.block(0, 63, 0), water);
        assert_eq!(
            game.world.block(0, 64, 0),
            registry.default_state(item).unwrap()
        );
        assert_eq!(game.held().unwrap().count, 1);
        assert_eq!(game.stats.get("used", item), 1);
    }
}

/// `Minecraft.startUseItem` tries the next hand after a failed `use`.
#[test]
#[ignore = "daily"]
fn fluid_placement_failure_leaves_the_off_hand_its_turn() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.set_mode(GameMode::Survival);
    let registry = &game.pack.assets.registry;
    let stone = registry.default_state("minecraft:stone").unwrap();
    let dirt = registry.default_state("minecraft:dirt").unwrap();
    game.world.set(0, 63, 0, stone).unwrap();
    look_down(&mut game, 65.0);
    *game.held_mut() = Some(ItemStack::new("minecraft:lily_pad", 1));
    game.offhand = Some(ItemStack::new("minecraft:dirt", 1));
    assert_eq!(game.use_item().unwrap(), Some(Hand::Off));
    assert_eq!(game.world.block(0, 64, 0), dirt);
    assert_eq!(&*game.held().unwrap().item, "minecraft:lily_pad");
    assert!(game.offhand.is_none());
}

#[test]
#[ignore = "daily"]
fn fluid_placement_reports_the_build_limit() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.options.dedicated = None;
    game.set_mode(GameMode::Survival);
    let water = game
        .pack
        .assets
        .registry
        .default_state("minecraft:water")
        .unwrap();
    game.world.set(0, 319, 0, water).unwrap();
    look_down(&mut game, 321.0);
    *game.held_mut() = Some(ItemStack::new("minecraft:frogspawn", 1));
    game.guest_use = Some(GuestUse::Item(Hand::Main));
    game.use_item().unwrap();
    let overlay = game.titles.overlay.as_ref().expect("build limit").plain();
    assert!(overlay.contains("319"), "{overlay:?}");
    assert_eq!(game.held().unwrap().count, 1);
    assert_eq!(game.stats.get("used", "minecraft:frogspawn"), 0);
}

/// Block and fluid tags have the same names but independent memberships.
/// A world's pack replaces water with lava for pads, and allows frogspawn
/// on dry stone. The other registry's tag still applies in each case.
#[test]
#[ignore = "daily"]
fn fluid_placement_uses_the_worlds_support_tags() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.set_mode(GameMode::Survival);
    look_down(&mut game, 65.0);
    let mut items = game.items().clone();
    items.fluid_tags.insert(
        "minecraft:supports_lily_pad".into(),
        ["minecraft:lava".to_owned()].into_iter().collect(),
    );
    items.block_tags.insert(
        "minecraft:supports_frogspawn".into(),
        ["minecraft:stone".to_owned()].into_iter().collect(),
    );
    game.server_items = Some(std::sync::Arc::new(items));
    let registry = game.pack.assets.registry.clone();
    let stone = registry.default_state("minecraft:stone").unwrap();
    let air = game.world.air;
    game.world.set(0, 62, 0, stone).unwrap();
    for (item, support, accepts) in [
        ("minecraft:lily_pad", "minecraft:lava", true),
        ("minecraft:lily_pad", "minecraft:water", false),
        ("minecraft:lily_pad", "minecraft:ice", true),
        ("minecraft:frogspawn", "minecraft:stone", true),
        ("minecraft:frogspawn", "minecraft:water", true),
        ("minecraft:frogspawn", "minecraft:lava", false),
    ] {
        let ground = registry.default_state(support).unwrap();
        game.world.set(0, 63, 0, ground).unwrap();
        game.world.set(0, 64, 0, air).unwrap();
        *game.held_mut() = Some(ItemStack::new(item, 2));
        game.guest_use = Some(GuestUse::Item(Hand::Main));
        game.use_item().unwrap();
        let plant = registry.default_state(item).unwrap();
        let (above, left) = if accepts { (plant, 1) } else { (air, 2) };
        assert_eq!(game.world.block(0, 64, 0), above, "{item} on {support}");
        assert_eq!(game.world.block(0, 63, 0), ground);
        assert_eq!(game.held().unwrap().count, left);
    }
}

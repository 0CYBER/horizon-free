//! `MinecartFurnace.addFuel`: the held stack fuels the cart when it is in the
//! `#minecraft:furnace_minecart_fuel` item tag, so a world's data pack that
//! changes the tag changes what fuels the cart (#20875).
use super::super::*;
use super::{CartKind, Minecart};
use crate::game::game_tests::tests::server_game;
use horizon_client::items::ItemStack;

/// A lone furnace cart, id 42, with no fuel.
fn furnace_cart(game: &mut Game<'_>) {
    game.carts.clear();
    game.carts.push(Minecart::new(
        42,
        CartKind::Furnace,
        Vec3::new(0.5, 64.0, 0.5),
    ));
}

/// Right-click the cart with two of `item`: the cart's fuel and the count left.
fn fuel_with(game: &mut Game<'_>, item: &str) -> (i32, u32) {
    furnace_cart(game);
    game.inventory[game.selected] = Some(ItemStack::new(item, 2));
    // MinecartFurnace.interact returns SUCCESS whether or not it took fuel.
    assert!(game.interact_cart(Some(InteractTarget {
        id: 42,
        location: [0.0, 0.0, 0.0],
    })));
    let left = game.inventory[game.selected]
        .as_ref()
        .map_or(0, |s| s.count);
    (game.carts[0].fuel, left)
}

/// The world's pack replaces the tag with blaze rods.
fn with_blaze_rod_fuel(game: &mut Game<'_>) {
    let dir = std::env::temp_dir().join(format!("horizon-cart-fuel-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let tags = dir.join("datapacks/fuel/data/minecraft/tags/item");
    std::fs::create_dir_all(&tags).unwrap();
    std::fs::write(
        dir.join("datapacks/fuel/pack.mcmeta"),
        r#"{"pack":{"description":"fixture"}}"#,
    )
    .unwrap();
    std::fs::write(
        tags.join("furnace_minecart_fuel.json"),
        r#"{"replace":true,"values":["minecraft:blaze_rod"]}"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("datapacks.json"),
        r#"{"enabled":["file/fuel"],"disabled":[]}"#,
    )
    .unwrap();
    game.world_root = dir;
    let root = game.options.resources.clone();
    let stack = crate::game::functions::pack_stack(
        &game.world_root,
        &root,
        &horizon_assets::resource_source::ResourceSource::directory(root.clone()),
        &Default::default(),
        false,
        &[],
        &[],
    );
    game.world_tables = game.stage_world_tables(&stack, false, &root).unwrap().0;
}

#[test]
#[ignore = "daily"]
fn a_data_pack_furnace_minecart_fuel_tag_decides_what_fuels_the_cart() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.creative = false;
    // Vanilla's tag: coal and charcoal, nothing else.
    assert_eq!(fuel_with(&mut game, "minecraft:coal"), (3600, 1));
    assert_eq!(fuel_with(&mut game, "minecraft:charcoal"), (3600, 1));
    assert_eq!(fuel_with(&mut game, "minecraft:blaze_rod"), (0, 2));

    with_blaze_rod_fuel(&mut game);
    assert_eq!(
        fuel_with(&mut game, "minecraft:blaze_rod"),
        (3600, 1),
        "the pack's tag adds blaze rods"
    );
    assert_eq!(
        fuel_with(&mut game, "minecraft:coal"),
        (0, 2),
        "a replacing tag drops coal"
    );
}

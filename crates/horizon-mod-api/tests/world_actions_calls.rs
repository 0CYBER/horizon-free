//! The host calls of the world-actions family can be written by a mod, with the names and types
//! a mod sees: handle methods take the handle's prefix and the host first. A rename that hides
//! one from the generator fails this build.

#[cfg(feature = "wasm-guest")]
#[path = "support/no_hooks.rs"]
mod no_hooks;

use mod_api::{
    Direction, InteractionResult, ItemStack, LevelRef, PlaceFeatureRefusal, ServerHost,
    StructureRefusal, UseRefusal,
};

/// Never run: it only has to compile, as a mod's code does.
#[allow(dead_code)]
fn a_mod_calls_each_one(host: &mut dyn ServerHost, level: LevelRef, stack: ItemStack) {
    let _: Result<bool, StructureRefusal> =
        level.generate_structure(host, [0, 64, 0], "minecraft:shipwreck");
    let _: Result<bool, PlaceFeatureRefusal> =
        level.place_feature(host, "minecraft:oak", [0, 64, 0]);
    let _: Result<bool, PlaceFeatureRefusal> =
        level.place_placed_feature(host, "minecraft:oak_checked", [0, 64, 0]);
    let _: Result<InteractionResult, UseRefusal> =
        level.use_item_on_block(host, [0, 64, 0], stack, Direction::Up);
}

#[test]
fn the_calls_exist_by_the_names_a_mod_writes() {
    let _: fn(&mut dyn ServerHost, LevelRef, ItemStack) = a_mod_calls_each_one;
}

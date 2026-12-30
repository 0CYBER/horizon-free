//! `FlowerPotBlock.useItemOn`: potting a plant awards `Stats.POT_FLOWER`
//! alone. The pot takes the click before `ItemStack.useOn`, so the plant's
//! `Stats.ITEM_USED` is never awarded.
use crate::game::{Hit, game_tests::tests::server_game};
use horizon_client::items::ItemStack;

const POS: [i32; 3] = [2, 4, 3];

/// Potting a poppy counts one `pot_flower` and no `used.poppy`, and the
/// poppy is used up.
#[test]
#[ignore = "daily"]
fn potting_a_plant_counts_flowers_potted_but_not_the_plant_as_used() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.creative = false;
    game.player = Some(
        horizon_client::motion::PlayerMotion::new(
            game.motion,
            horizon_core::geometry::Vec3::new(2.5, 4.0, 2.5),
        )
        .unwrap(),
    );
    let registry = &game.pack.assets.registry.clone();
    let pot = registry.default_state("minecraft:flower_pot").unwrap();
    game.world.set(POS[0], POS[1], POS[2], pot).unwrap();
    *game.held_mut() = Some(ItemStack::new("minecraft:poppy", 2));
    let hit = Hit {
        pos: POS,
        inside: false,
        face: [0, 1, 0],
        point: [
            f64::from(POS[0]) + 0.5,
            f64::from(POS[1]) + 0.5,
            f64::from(POS[2]) + 0.5,
        ],
    };
    game.forced_hit = Some(hit);
    assert!(
        game.use_hand(Some(&hit)).unwrap(),
        "the pot takes the poppy"
    );
    let potted = registry
        .state(game.world.block(POS[0], POS[1], POS[2]))
        .map(|state| state.name.as_str());
    assert_eq!(potted, Some("minecraft:potted_poppy"));
    assert_eq!(
        game.held().map(|stack| stack.count),
        Some(1),
        "one poppy used up"
    );
    assert_eq!(game.stats.get("custom", "minecraft:pot_flower"), 1);
    assert_eq!(game.stats.get("used", "minecraft:poppy"), 0);
}

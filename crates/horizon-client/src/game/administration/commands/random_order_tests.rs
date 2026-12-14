//! `sort=random` (and `@r`) shuffle with `Collections.shuffle(c)`
//! (`EntitySelectorParser.ORDER_RANDOM`), whose random is the JDK's own: the level
//! random draws nothing, whatever the selector finds.
use crate::game::commands::Target;
use horizon_core::geometry::Vec3;
use horizon_core::random::RandomSource;
use std::collections::HashSet;

#[test]
#[ignore = "daily"]
fn random_order_leaves_the_level_random_alone() {
    use horizon_client::motion::PlayerMotion;
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::server_game(&mut resources);
    game.build_registries();
    game.set_allow_commands(true);
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
    let mut summoned = HashSet::new();
    for n in 1..=3 {
        assert!(game.run_command(&format!(
            "summon cow {}.5 64 4.5 {{UUID:[I;273,0,0,{n}],NoAI:1b,NoGravity:1b}}",
            4 * n
        )));
        summoned.insert(game.target_with_uuid([273, 0, 0, n]).unwrap());
    }
    let selector = horizon_client::command::selector::parse(
        &mut horizon_client::command::Reader::new("@e[type=cow,sort=random]"),
        &game.ui.registries,
        true,
    )
    .unwrap();
    let mut untouched = game.world.random.clone();
    let found: HashSet<Target> = game.select(&selector).into_iter().collect();
    assert_eq!(found, summoned);
    assert_eq!(game.world.random.next_long(), untouched.next_long());
}

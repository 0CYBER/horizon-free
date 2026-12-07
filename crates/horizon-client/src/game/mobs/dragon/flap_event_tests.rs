//! `EnderDragon.aiStep`'s `processFlappingMovement`: a wing beat posts FLAP.
use super::SpawnSite;
use crate::game::native_entity_refs::tests::with_game;
use crate::game::sculk::TEST_POSTED_EVENTS;

#[test]
#[ignore = "daily"]
fn a_wing_beat_posts_flap_from_the_dragon_on_the_next_tick() {
    with_game(|game| {
        game.dragon.discard();
        game.spawn_dragon_spawned([0.0, 80.0, 0.0], SpawnSite::Plain)
            .unwrap();
        // Mth.cos(t * 2π) rose through -0.3 between last tick's oFlapTime
        // (0.7: -0.309) and flapTime (0.75: 0): isFlapping.
        let d = game.dragon.as_mut().unwrap();
        (d.old_flap, d.flap) = (0.7, 0.75);
        let at = [d.position.x, d.position.y, d.position.z];
        let flaps = |game: &mut crate::game::Game<'_>| {
            TEST_POSTED_EVENTS.with(|e| *e.borrow_mut() = Some(Vec::new()));
            game.tick_dragon();
            TEST_POSTED_EVENTS
                .with(|e| e.borrow_mut().take().unwrap())
                .into_iter()
                .filter(|(event, ..)| *event == "minecraft:flap")
                .map(|(_, pos, _)| pos)
                .collect::<Vec<_>>()
        };
        // Posted before this tick's move, from where the dragon stood.
        assert_eq!(flaps(game), vec![at]);
        // This tick's step started from 0.75 and stays above -0.3: no beat.
        assert_eq!(flaps(game), Vec::<[f64; 3]>::new());
    });
}

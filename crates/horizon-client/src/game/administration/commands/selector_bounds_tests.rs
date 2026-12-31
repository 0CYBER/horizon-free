use super::*;
use horizon_client::{entities::ArmorStand, mobs::Mob};

#[test]
#[ignore = "daily"]
fn actual_selector_uses_body_overlap_but_distance_stays_at_the_origin() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/horizon-client")
        .join(horizon_core::VANILLA_VERSION);
    if !root.join("entity-types.json").exists() {
        eprintln!("Prepared resources unavailable; Game selector coverage did not run");
        return;
    }
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::loaded_game(
        &mut resources,
        root,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
    );
    game.build_registries();
    let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
    game.mobs
        .push(Mob::new(30, kind, Vec3::new(10.5, 220.0, 10.5), 0.0));
    let target = Target::Mob(30);
    let mut selector = Selector {
        kind: 'e',
        include_entities: true,
        limit: usize::MAX,
        delta: [Some(0.0); 3],
        ..Default::default()
    };
    let origin = [9.5, 220.0, 10.5];
    assert_eq!(
        game.select_in_level(vec![target], &selector, origin),
        vec![(target, 1.0)]
    );
    selector.distance = Some((None, Some(0.9)));
    assert!(
        game.select_in_level(vec![target], &selector, origin)
            .is_empty()
    );
    selector.distance = None;
    assert!(
        game.select_in_level(vec![target], &selector, [11.0, 220.0, 10.5])
            .is_empty()
    );
    selector.delta = [Some(-1.0), None, None];
    assert_eq!(
        game.select_in_level(vec![target], &selector, [11.5, 220.0, 10.5])
            .len(),
        1
    );
    game.armor_stands
        .push(ArmorStand::new(31, Vec3::new(30.5, 220.0, 10.5), 0.0));
    selector.delta = [Some(0.0); 3];
    for (x, count) in [(29.5, 1), (29.25, 0), (30.75, 0), (29.250000000000004, 1)] {
        assert_eq!(
            game.select_in_level(vec![Target::Stand(31)], &selector, [x, 220.0, 10.5])
                .len(),
            count
        );
    }
}

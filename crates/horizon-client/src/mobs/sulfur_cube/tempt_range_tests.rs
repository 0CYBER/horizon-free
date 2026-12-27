use super::SulfurTempt;
use crate::items::MobVisibility;
use crate::mobs::Mob;
use crate::mobs::world::{test_player, with_test_world};
use horizon_core::geometry::Vec3;
use std::sync::Arc;

/// `LivingEntity.getVisibilityPercent` is at most 10, however much the worn
/// `mob_visibility` components multiply to: the tempt range of 8 ends at 80.
#[test]
#[ignore = "daily"]
fn worn_visibility_scales_the_tempt_range_ten_times_at_most() {
    let ran = with_test_world(&[], |w, types| {
        let kind = Arc::new(types.types["minecraft:sulfur_cube"].clone());
        let mut cube = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
        cube.extra.age = -100;
        assert!(cube.is_baby());
        let seen_more = Arc::new(MobVisibility {
            targeting: ["minecraft:sulfur_cube".to_owned()].into(),
            visibility: 10.0,
        });
        let tempted = |distance: f64| {
            let mut world = w.clone();
            let mut player = test_player(Vec3::new(0.5 + distance, 64.0, 0.5));
            player.main_hand = cube.kind.food.first().map(|food| food.as_str().into());
            assert!(player.main_hand.is_some());
            player.mob_visibility = vec![seen_more.clone(), seen_more.clone()];
            world.player = Some(player);
            SulfurTempt::tempted_by(&cube, &world)
        };
        assert!(tempted(79.0));
        assert!(!tempted(81.0));
    });
    assert!(ran, "vanilla data is missing");
}

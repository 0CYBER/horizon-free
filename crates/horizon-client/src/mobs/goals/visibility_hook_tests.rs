use crate::mobs::world::{test_player, with_test_world};
use crate::mobs::{Mob, MobHooks, PlayerView};
use horizon_core::geometry::Vec3;
use std::sync::Arc;

/// A mod's `living_visibility`: a quarter as visible to mob 1, a
/// hundred times as visible to anyone else.
struct Scale;
impl MobHooks for Scale {
    fn enderman_anger_suppressed(&self, _: u32, _: &PlayerView) -> bool {
        false
    }
    fn can_grief(&self, _: u32, rule: bool) -> bool {
        rule
    }
    fn grief_hooked(&self) -> bool {
        false
    }
    fn living_visibility(&self, _: &PlayerView, looking: u32, visibility: f64) -> f64 {
        if looking == 1 {
            visibility * 0.25
        } else {
            visibility * 100.0
        }
    }
}

/// NeoForge's `LivingVisibilityEvent` scales the range a targeting check
/// sees the player from, and `getVisibilityPercent` clamps it to 10.
#[test]
#[ignore = "daily"]
fn a_mods_visibility_scales_the_targeting_range() {
    assert!(
        with_test_world(&[], |w, types| {
            let mut w = w.clone();
            let kind = Arc::new(types.types["minecraft:zombie"].clone());
            let mut near = Mob::new(1, kind.clone(), Vec3::new(0.5, 64.0, 0.5), 0.0);
            let mut far = Mob::new(2, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
            w.player = Some(test_player(Vec3::new(10.5, 64.0, 0.5)));
            assert!(near.can_see_player_through_walls(&w, 16.0));
            w.mob_hooks = Some(&Scale);
            assert!(
                !near.can_see_player_through_walls(&w, 16.0),
                "16 x 0.25 = 4 blocks"
            );
            // x100 clamps to 10: 160 blocks.
            w.player = Some(test_player(Vec3::new(150.5, 64.0, 0.5)));
            assert!(far.can_see_player_through_walls(&w, 16.0));
            w.player = Some(test_player(Vec3::new(170.5, 64.0, 0.5)));
            assert!(!far.can_see_player_through_walls(&w, 16.0));
        }),
        "vanilla data is missing"
    );
}

/// A worn head's `mob_visibility` halves the range only for the types
/// vanilla names: a zombie head fools a zombie, not a husk, and a
/// skeleton skull a skeleton, not a stray.
#[test]
#[ignore = "daily"]
fn a_worn_head_hides_the_player_only_from_its_own_type() {
    assert!(
        with_test_world(&[], |w, types| {
            let mut w = w.clone();
            let mob = |id, name: &str| {
                let kind = Arc::new(types.types[name].clone());
                Mob::new(id, kind, Vec3::new(0.5, 64.0, 0.5), 0.0)
            };
            let items = w.items.expect("the item table");
            let wearing = |head: &str| {
                let mut p = test_player(Vec3::new(10.5, 64.0, 0.5));
                p.head = Some(head.into());
                let mut armor = [None, None, None, None];
                armor[0] = Some(crate::items::ItemStack::new(head, 1));
                p.mob_visibility = crate::mobs::visibility::player_worn(
                    items,
                    None,
                    None,
                    &armor,
                    &Default::default(),
                );
                p
            };
            // 16 blocks, halved to 8: the player 10 blocks away is unseen.
            for (looking, head, hidden) in [
                ("minecraft:zombie", "minecraft:zombie_head", true),
                ("minecraft:husk", "minecraft:zombie_head", false),
                ("minecraft:skeleton", "minecraft:skeleton_skull", true),
                ("minecraft:stray", "minecraft:skeleton_skull", false),
                ("minecraft:creeper", "minecraft:creeper_head", true),
                ("minecraft:piglin_brute", "minecraft:piglin_head", true),
                ("minecraft:zombie", "minecraft:skeleton_skull", false),
            ] {
                w.player = Some(wearing(head));
                let mut m = mob(1, looking);
                assert_eq!(
                    m.can_see_player_through_walls(&w, 16.0),
                    !hidden,
                    "{looking} looking at {head}"
                );
            }
        }),
        "vanilla data is missing"
    );
}

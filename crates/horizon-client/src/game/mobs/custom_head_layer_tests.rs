//! `CustomHeadLayer` draws the head slot only on the renderers that add one, under their own
//! `Transforms` (horizon-rust/horizon#20914): a creeper, pig or enderman wearing a pumpkin shows
//! nothing on its head, a sulfur cube wears the skull it swallowed, and a villager's worn item
//! sits higher than the wandering trader's.
use super::Game;
use horizon_client::{items::ItemStack, mesher::Vertex, mobs::Mob};
use horizon_items::equipment::{BODY, HEAD};

/// The camera, south of the mob and looking at it.
const CAMERA: glam::DVec3 = glam::DVec3::new(0.5, 64.0, -4.5);
const LIGHT: u32 = 240 | 240 << 8;

/// A mob of type `kind` at (0.5, 64, 0.5) facing south, wearing `head` and `body`.
fn mob(game: &Game<'_>, kind: &str, head: Option<ItemStack>, body: Option<ItemStack>) -> Mob {
    let kind = game.res.mob_types().get(kind).unwrap().clone();
    let at = horizon_core::geometry::Vec3::new(0.5, 64.0, 0.5);
    let mut mob = Mob::new(7, kind, at, 0.0);
    mob.extra.equipment.set(HEAD, head);
    mob.extra.equipment.set(BODY, body);
    mob
}

/// What one frame draws for the blocks and items the mob holds and wears.
fn worn(game: &Game<'_>, mob: &Mob) -> Vec<Vertex> {
    let mut out = Vec::new();
    game.mob_block_geometry(mob, CAMERA, 1.0, LIGHT, true, None, &mut out);
    out
}

fn pumpkin() -> Option<ItemStack> {
    Some(ItemStack::new("minecraft:carved_pumpkin", 1))
}

#[test]
#[ignore = "daily"]
fn only_a_renderer_with_a_custom_head_layer_draws_the_head_slot() {
    super::native_entity_refs::tests::with_client_game(|game| {
        for kind in [
            "minecraft:zombie",
            "minecraft:frostbite",
            "minecraft:skeleton",
            "minecraft:piglin",
            "minecraft:pillager",
            "minecraft:villager",
            "minecraft:wandering_trader",
            "minecraft:copper_golem",
            "minecraft:sulfur_cube",
        ] {
            let m = mob(game, kind, pumpkin(), None);
            assert!(!worn(game, &m).is_empty(), "{kind} wears its pumpkin");
        }
        let mut ominous = ItemStack::new(horizon_client::mobs::raider::BANNER, 1);
        ominous.data_mut().ominous_banner = true;
        for kind in [
            "minecraft:creeper",
            "minecraft:pig",
            "minecraft:cow",
            "minecraft:spider",
            "minecraft:enderman",
            "minecraft:witch",
            "minecraft:giant",
        ] {
            let m = mob(game, kind, pumpkin(), None);
            assert!(worn(game, &m).is_empty(), "{kind} draws no pumpkin");
            let m = mob(
                game,
                kind,
                Some(ItemStack::new("minecraft:skeleton_skull", 1)),
                None,
            );
            assert!(worn(game, &m).is_empty(), "{kind} draws no skull");
            let m = mob(game, kind, Some(ominous.clone()), None);
            assert!(worn(game, &m).is_empty(), "{kind} draws no ominous banner");
        }
    });
}

#[test]
#[ignore = "daily"]
fn a_sulfur_cube_wears_the_skull_it_swallowed() {
    super::native_entity_refs::tests::with_client_game(|game| {
        let skull = Some(ItemStack::new("minecraft:skeleton_skull", 1));
        let m = mob(game, "minecraft:sulfur_cube", None, skull);
        assert!(!worn(game, &m).is_empty());
    });
}

#[test]
#[ignore = "daily"]
fn a_villagers_worn_item_sits_higher_than_a_wandering_traders() {
    super::native_entity_refs::tests::with_client_game(|game| {
        // Both draw the villager model at 0.9375; `VillagerRenderer.CUSTOM_HEAD_TRANSFORMS`'s
        // yOffset of -0.1171875 model units lifts the villager's item, the trader's
        // `Transforms.DEFAULT` leaves it.
        let villager = worn(game, &mob(game, "minecraft:villager", pumpkin(), None));
        let trader = worn(
            game,
            &mob(game, "minecraft:wandering_trader", pumpkin(), None),
        );
        assert_eq!(villager.len(), trader.len());
        assert!(!villager.is_empty());
        for (v, t) in villager.iter().zip(&trader) {
            assert!(
                (v.pos[0] - t.pos[0]).abs() < 1e-4,
                "{:?} {:?}",
                v.pos,
                t.pos
            );
            assert!(
                (v.pos[1] - t.pos[1] - 0.117_187_5 * 0.9375).abs() < 1e-4,
                "{:?} {:?}",
                v.pos,
                t.pos
            );
            assert!(
                (v.pos[2] - t.pos[2]).abs() < 1e-4,
                "{:?} {:?}",
                v.pos,
                t.pos
            );
        }
    });
}

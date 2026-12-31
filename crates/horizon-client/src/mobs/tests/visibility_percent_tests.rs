use super::*;
use crate::items::{ItemStack, Items};
use horizon_items::item_nbt::item_from_nbt;

/// The player's `visibility_percent` with `worn` in the main hand and on
/// the head and chest, for a mob of type `looking`.
fn see(items: &Items, worn: [Option<&ItemStack>; 3], looking: &str) -> f64 {
    let mut player = world::test_player(Vec3::ZERO);
    let armor = [worn[1].cloned(), worn[2].cloned(), None, None];
    player.mob_visibility =
        visibility::player_worn(items, worn[0], None, &armor, &Default::default());
    player.visibility_percent(looking)
}

/// `LivingEntity.getVisibilityPercent` halves the range for the mob named
/// on the worn head, and leaves every other mob at full range. A skull
/// held in the hand does not count: its equippable slot is the head.
#[test]
#[ignore = "daily"]
fn worn_mob_heads_halve_that_mobs_detection_range() {
    let ran = world::with_test_world(&[], |w, _| {
        let items = w.items.expect("the item table");
        let head = |id: &str, looking: &str| {
            see(items, [None, Some(&ItemStack::new(id, 1)), None], looking)
        };
        for (id, looking, visibility) in [
            ("minecraft:skeleton_skull", "minecraft:skeleton", 0.5),
            ("minecraft:zombie_head", "minecraft:zombie", 0.5),
            ("minecraft:creeper_head", "minecraft:creeper", 0.5),
            ("minecraft:piglin_head", "minecraft:piglin", 0.5),
            ("minecraft:piglin_head", "minecraft:piglin_brute", 0.5),
            ("minecraft:skeleton_skull", "minecraft:zombie", 1.0),
            ("minecraft:piglin_head", "minecraft:zombified_piglin", 1.0),
            (
                "minecraft:wither_skeleton_skull",
                "minecraft:wither_skeleton",
                1.0,
            ),
        ] {
            assert_eq!(head(id, looking), visibility, "{looking} looking at {id}");
        }
        let mut sneaking = world::test_player(Vec3::ZERO);
        sneaking.sneaking = true;
        let skull = ItemStack::new("minecraft:skeleton_skull", 1);
        let armor = [Some(skull.clone()), None, None, None];
        sneaking.mob_visibility =
            visibility::player_worn(items, None, None, &armor, &Default::default());
        assert_eq!(sneaking.visibility_percent("minecraft:skeleton"), 0.4);
        assert_eq!(
            see(items, [Some(&skull), None, None], "minecraft:skeleton"),
            1.0
        );
    });
    assert!(ran, "vanilla data is missing");
}

/// The component on the stack decides, in whichever slot its `equippable`
/// names, and a stack without the component hides nobody.
#[test]
#[ignore = "daily"]
fn a_stacks_own_mob_visibility_counts_in_its_slot() {
    let ran = world::with_test_world(&[], |w, _| {
        let items = w.items.expect("the item table");
        let stack = |id: &str, components: &str| {
            let tag = crate::command::snbt::parse_fully(&format!(
                "{{id:\"{id}\",count:1,components:{{{components}}}}}"
            ))
            .expect("the stack's data");
            item_from_nbt(&tag).expect("a stack")
        };
        let hidden = r#""minecraft:mob_visibility":{targeting_entity_types:["minecraft:zombie","husk"],visibility:0.25f}"#;
        let helmet = stack("minecraft:leather_helmet", hidden);
        let chestplate = stack("minecraft:iron_chestplate", hidden);
        for (worn, looking, visibility) in [
            ([None, Some(&helmet), None], "minecraft:zombie", 0.25),
            ([None, Some(&helmet), None], "minecraft:husk", 0.25),
            ([None, Some(&helmet), None], "minecraft:skeleton", 1.0),
            ([None, None, Some(&chestplate)], "minecraft:zombie", 0.25),
            (
                [None, Some(&helmet), Some(&chestplate)],
                "minecraft:zombie",
                0.0625,
            ),
            // Not in the slot its `equippable` names.
            ([Some(&helmet), None, None], "minecraft:zombie", 1.0),
            ([None, Some(&chestplate), None], "minecraft:zombie", 1.0),
        ] {
            assert_eq!(see(items, worn, looking), visibility, "{worn:?} {looking}");
        }
        // An entity type tag, a visibility above 1, and a removed component.
        let undead = stack(
            "minecraft:leather_helmet",
            r##""minecraft:mob_visibility":{targeting_entity_types:"#minecraft:undead",visibility:2.0f}"##,
        );
        assert_eq!(
            see(items, [None, Some(&undead), None], "minecraft:stray"),
            2.0
        );
        let bare = stack("minecraft:zombie_head", r#""!minecraft:mob_visibility":{}"#);
        assert_eq!(
            see(items, [None, Some(&bare), None], "minecraft:zombie"),
            1.0
        );
    });
    assert!(ran, "vanilla data is missing");
}

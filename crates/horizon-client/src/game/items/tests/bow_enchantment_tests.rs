//! `BowItem.releaseUsing` through `ProjectileWeaponItem.draw` and `shoot`: the
//! bow's enchantment components decide the arrows it fires, and the ammunition
//! is whatever `#minecraft:arrows` lists.
use crate::game::Game;
use horizon_client::items::ItemStack;

/// A game on the prepared resources with a creative player (as `crossbow.rs`).
fn game_with_player<'a>(
    root: &std::path::Path,
    resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>,
) -> Game<'a> {
    let mut game = crate::game::game_tests::tests::loaded_game(
        resources,
        root.to_path_buf(),
        crate::game::execution_role::ExecutionRole::IntegratedServer,
    );
    game.creative = true;
    game.player = Some(
        horizon_client::motion::PlayerMotion::new(
            game.motion,
            horizon_core::geometry::Vec3::new(10.5, 64.0, -3.25),
        )
        .unwrap(),
    );
    // A still player: `known_player_movement` is the last tick's step.
    game.previous_position = game.player.as_ref().expect("a player").position;
    game.audio.capture = Some(Vec::new());
    game
}

/// A survival game on the prepared resources whose active enchantment
/// table also defines `ammo_test:<name>` for each `(name, effects)` data
/// pack enchantment, staged from a temporary world data pack (as
/// `projectile_spawned_tests` stages its own).
fn with_ammo_enchantments(defs: &[(&str, &serde_json::Value)], test: impl FnOnce(&mut Game<'_>)) {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let mut resources = None;
    let mut game = game_with_player(&root, &mut resources);
    game.creative = false;
    let world = tempfile::tempdir().unwrap();
    let pack = world.path().join("datapacks/ammo");
    let definitions = pack.join("data/ammo_test/enchantment");
    std::fs::create_dir_all(&definitions).unwrap();
    std::fs::write(
        pack.join("pack.mcmeta"),
        r#"{"pack":{"description":"ammo_use fixture"}}"#,
    )
    .unwrap();
    std::fs::write(
        world.path().join("datapacks.json"),
        r#"{"enabled":["file/ammo"],"disabled":[]}"#,
    )
    .unwrap();
    for (name, effects) in defs {
        let definition = serde_json::json!({
            "description": "fixture", "supported_items": "#minecraft:enchantable/bow",
            "weight": 1, "max_level": 3,
            "min_cost": {"base": 1, "per_level_above_first": 0},
            "max_cost": {"base": 1, "per_level_above_first": 0},
            "anvil_cost": 1, "slots": ["mainhand"],
            "effects": effects,
        });
        std::fs::write(
            definitions.join(format!("{name}.json")),
            serde_json::to_vec(&definition).unwrap(),
        )
        .unwrap();
    }
    game.world_root = world.path().to_path_buf();
    let stack = game.reload_datapacks(false, &[]).unwrap();
    let resources_root = game.options.resources.clone();
    game.world_tables = game
        .stage_world_tables(&stack, false, &resources_root)
        .unwrap()
        .0;
    for (name, _) in defs {
        assert!(
            game.stations()
                .enchantments
                .get(&format!("ammo_test:{name}"))
                .is_some(),
            "{name} did not load"
        );
    }
    test(&mut game);
}

/// The horizontal heading `p` was shot with, in degrees:
/// `Projectile.shootFromRotation` sends it along `(-sin(yaw), ..., cos(yaw))`.
fn heading(p: &horizon_client::projectiles::Projectile) -> f32 {
    (-p.velocity.x as f32)
        .atan2(p.velocity.z as f32)
        .to_degrees()
}

/// `AbstractArrow`'s constructor asks the weapon for its piercing count
/// (`EnchantmentHelper.getPiercingCount`): a bow with Piercing 4 shoots arrows
/// that pass through four entities. Before, only a crossbow's arrows carried
/// a pierce level, so a piercing bow's arrow stopped at the first mob.
#[test]
#[ignore = "daily"]
fn a_piercing_bow_shoots_arrows_that_pierce_their_level() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let mut resources = None;
    let mut game = game_with_player(&root, &mut resources);
    let mut bow = ItemStack::new("minecraft:bow", 1);
    bow.enchant("minecraft:piercing", 4);
    *game.held_mut() = Some(bow);
    let bow = game.held().unwrap().clone();
    let before = game.creatures.projectiles.len();
    game.release_bow(&bow, 20);
    let pierce: Vec<u8> = game.creatures.projectiles[before..]
        .iter()
        .filter_map(|p| p.arrow.as_ref().map(|a| a.pierce))
        .collect();
    assert_eq!(pierce, vec![4]);
}

/// `AbstractArrow`'s constructor hands the drawn arrow to the weapon's
/// `projectile_piercing` requirements: one arrow, not the stack it came from,
/// also when the shot uses two.
#[test]
#[ignore = "daily"]
fn a_bows_piercing_requirement_sees_the_drawn_arrow() {
    let effects = |count: u32| {
        serde_json::json!({"minecraft:projectile_piercing": [{
            "effect": {"type": "minecraft:add", "value": 4},
            "requirements": {"type": "minecraft:match_tool", "predicate": {
                "items": "minecraft:arrow", "count": count}},
        }]})
    };
    let (one, four) = (effects(1), effects(4));
    let mut two_used = effects(1);
    two_used["minecraft:ammo_use"] =
        serde_json::json!([{"effect": {"type": "minecraft:set", "value": 2}}]);
    let defs = [("one", &one), ("four", &four), ("two_used", &two_used)];
    with_ammo_enchantments(&defs, |game| {
        for (enchantment, pierce) in [
            ("ammo_test:one", 4),
            ("ammo_test:four", 0),
            ("ammo_test:two_used", 4),
        ] {
            let mut bow = ItemStack::new("minecraft:bow", 1);
            bow.enchant(enchantment, 1);
            *game.held_mut() = Some(bow.clone());
            game.inventory[9] = Some(ItemStack::new("minecraft:arrow", 4));
            let before = game.creatures.projectiles.len();
            game.release_bow(&bow, 20);
            let arrow = game.creatures.projectiles[before..].first().unwrap();
            assert_eq!(
                arrow.arrow.as_ref().unwrap().pierce,
                pierce,
                "{enchantment}"
            );
        }
    });
}

/// `ProjectileWeaponItem.draw` counts the projectiles through the weapon's
/// `projectile_count` and `shoot` fans them by its `projectile_spread`:
/// Multishot's +2 arrows, 10 degrees apart, centred on the view — so 0, -10
/// and +10 degrees in the order they are shot. `useAmmo` takes one arrow and
/// marks the extra ones `INTANGIBLE_PROJECTILE`, so only the first is the
/// player's to take. Before, a multishot bow shot one arrow.
#[test]
#[ignore = "daily"]
fn a_multishot_bow_fires_three_arrows_ten_degrees_apart() {
    use horizon_client::arrows::Pickup;
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let mut resources = None;
    let mut game = game_with_player(&root, &mut resources);
    // Not creative, with a stack of arrows to draw from.
    game.creative = false;
    let mut bow = ItemStack::new("minecraft:bow", 1);
    bow.enchant("minecraft:multishot", 1);
    *game.held_mut() = Some(bow);
    game.inventory[9] = Some(ItemStack::new("minecraft:arrow", 4));
    let bow = game.held().unwrap().clone();
    // Looking somewhere other than the axes: the fan is centred on the view.
    game.yaw = 37.0;
    let before = game.creatures.projectiles.len();
    game.release_bow(&bow, 20);
    let arrows = &game.creatures.projectiles[before..];
    let headings: Vec<f32> = arrows.iter().map(heading).collect();
    assert_eq!(headings.len(), 3, "{headings:?}");
    // One of the four arrows is used, and only the first is the player's.
    assert_eq!(game.inventory[9].as_ref().map(|s| s.count), Some(3));
    let pickup: Vec<Pickup> = arrows
        .iter()
        .map(|p| p.arrow.as_ref().expect("an arrow").pickup)
        .collect();
    assert_eq!(
        pickup,
        [Pickup::Allowed, Pickup::CreativeOnly, Pickup::CreativeOnly]
    );
    // `Projectile.shoot`'s inaccuracy is up to about a degree of that fan.
    let yaw = game.yaw;
    for (i, want) in [0.0f32, -10.0, 10.0].into_iter().enumerate() {
        let mut off = (headings[i] - yaw + 180.0) % 360.0;
        if off < 0.0 {
            off += 360.0;
        }
        let off = off - 180.0;
        assert!(
            (off - want).abs() < 1.5,
            "arrow {i} at {off} degrees, want {want}: {headings:?}"
        );
    }
}

/// `BowItem.use`: no ammunition and not creative is FAIL -- the use does not
/// start and the result is no consuming success -- while ammunition (or
/// creative) starts the draw as before.
#[test]
#[ignore = "daily"]
fn a_bow_without_ammunition_fails_instead_of_starting() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let mut resources = None;
    let mut game = game_with_player(&root, &mut resources);
    game.creative = false;
    *game.held_mut() = Some(ItemStack::new("minecraft:bow", 1));
    assert!(
        !game.use_hand(None).unwrap(),
        "FAIL does not consume the action: the other hand gets its turn"
    );
    assert!(game.use_failed, "no ammunition: FAIL, not a consuming use");
    assert!(game.using.is_none(), "the bow is not drawn");
    game.use_failed = false;
    game.inventory[9] = Some(ItemStack::new("minecraft:arrow", 1));
    assert!(game.use_hand(None).unwrap());
    assert!(!game.use_failed, "with an arrow the draw starts");
    assert!(game.using.is_some());
}

/// `EnchantmentHelper.processAmmoUse` through `useAmmo`: Infinity's
/// `ammo_use` set 0 for a plain arrow draws it intangible and uses no arrow
/// from the stack, in survival.
#[test]
#[ignore = "daily"]
fn an_infinity_bow_fires_without_using_an_arrow() {
    use horizon_client::arrows::Pickup;
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let mut resources = None;
    let mut game = game_with_player(&root, &mut resources);
    game.creative = false;
    let mut bow = ItemStack::new("minecraft:bow", 1);
    bow.enchant("minecraft:infinity", 1);
    *game.held_mut() = Some(bow);
    game.inventory[9] = Some(ItemStack::new("minecraft:arrow", 1));
    let bow = game.held().unwrap().clone();
    let before = game.creatures.projectiles.len();
    game.release_bow(&bow, 20);
    let arrows = &game.creatures.projectiles[before..];
    assert_eq!(arrows.len(), 1, "one arrow is shot");
    assert_eq!(
        game.inventory[9].as_ref().map(|s| s.count),
        Some(1),
        "Infinity uses no arrow"
    );
    assert_eq!(
        arrows[0].arrow.as_ref().expect("an arrow").pickup,
        Pickup::CreativeOnly,
        "the drawn arrow is intangible"
    );
}

/// `ProjectileWeaponItem.ARROW_ONLY` is `itemStack.is(ItemTags.ARROWS)`: an
/// item a data pack adds to `#minecraft:arrows` is bow and crossbow ammunition.
/// Before, `is_arrow` listed the three vanilla ids.
#[test]
fn an_item_a_pack_adds_to_the_arrows_tag_is_ammunition() {
    use crate::game::crossbow::projectile_slot;
    use crate::game::shield::OFFHAND_SLOT;
    use horizon_client::items::Items;
    let tag = |values: &[&str]| {
        std::collections::HashMap::from([(
            "minecraft:arrows".to_owned(),
            values.iter().map(|v| (*v).to_owned()).collect(),
        )])
    };
    let items = Items::for_tests(tag(&["minecraft:arrow", "test:bone_arrow"]));
    let mut inventory = vec![None; 36];
    inventory[9] = Some(ItemStack::new("test:bone_arrow", 4));
    let hands = [(OFFHAND_SLOT, None), (0, None)];
    assert_eq!(
        projectile_slot("minecraft:bow", hands, &inventory, &items),
        Some(9)
    );
    // An item the tag does not list stays out of the bow.
    inventory[9] = Some(ItemStack::new("test:pebble", 4));
    assert_eq!(
        projectile_slot("minecraft:bow", hands, &inventory, &items),
        None
    );
}

/// `ProjectileWeaponItem.useAmmo`'s `split(amount)`: an `ammo_use` of 2
/// uses two arrows and the fired arrow's pickup stack carries both; a
/// negative `ammo_use`'s split copy is discarded (no arrow leaves) while
/// `shrink(negative)` grows the source stack by the amount.
#[test]
#[ignore = "daily"]
fn a_bows_ammo_use_splits_the_arrow_stack_like_vanilla_split() {
    use horizon_client::arrows::Pickup;
    let two = serde_json::json!({"minecraft:ammo_use":[{
        "effect": {"type": "minecraft:set", "value": 2.0}
    }]});
    let negative = serde_json::json!({"minecraft:ammo_use":[{
        "effect": {"type": "minecraft:set", "value": -2.0}
    }]});
    with_ammo_enchantments(&[("two", &two), ("negative", &negative)], |game| {
        let mut bow = ItemStack::new("minecraft:bow", 1);
        bow.enchant("ammo_test:two", 1);
        *game.held_mut() = Some(bow);
        game.inventory[9] = Some(ItemStack::new("minecraft:arrow", 4));
        let bow = game.held().unwrap().clone();
        let before = game.creatures.projectiles.len();
        game.release_bow(&bow, 20);
        let arrows = &game.creatures.projectiles[before..];
        assert_eq!(arrows.len(), 1, "one arrow is shot");
        let arrow = arrows[0].arrow.as_ref().expect("an arrow");
        assert_eq!(
            arrow.pickup_item.count, 2,
            "split(2) is the arrow's pickup stack"
        );
        assert_eq!(arrow.pickup, Pickup::Allowed, "the split arrow is tangible");
        assert_eq!(
            game.inventory[9].as_ref().map(|s| s.count),
            Some(2),
            "two arrows are used"
        );

        let mut bow = ItemStack::new("minecraft:bow", 1);
        bow.enchant("ammo_test:negative", 1);
        *game.held_mut() = Some(bow);
        game.inventory[9] = Some(ItemStack::new("minecraft:arrow", 3));
        let bow = game.held().unwrap().clone();
        let before = game.creatures.projectiles.len();
        game.release_bow(&bow, 20);
        assert_eq!(
            game.creatures.projectiles.len(),
            before,
            "a negative split draws no arrow"
        );
        assert_eq!(
            game.inventory[9].as_ref().map(|s| s.count),
            Some(5),
            "shrink(-2) grows the stack from 3 to 5"
        );
    });
}

/// Vanilla `draw` then `shoot` order: `processProjectileCount`, then the
/// first projectile's `ammo_use`, then `processProjectileSpread`. Both
/// effects here gate on a `random_chance` coin from the level random, so
/// which draw each effect sees decides whether the arrow is free
/// (intangible, no arrow used) and whether the volley fans by 20 degrees.
/// The level random is advanced until the first two draws straddle the
/// coin, so evaluating the spread first would flip both outcomes.
#[test]
#[ignore = "daily"]
fn a_bows_projectile_spread_draws_after_its_ammo_use() {
    use horizon_client::arrows::Pickup;
    use horizon_core::random::RandomSource;
    let coin = |value: f64| {
        serde_json::json!([{
            "requirements": {"type": "minecraft:random_chance", "chance": 0.5},
            "effect": {"type": "minecraft:set", "value": value}
        }])
    };
    let order = serde_json::json!({
        "minecraft:projectile_count": [{
            "effect": {"type": "minecraft:set", "value": 3.0}
        }],
        "minecraft:ammo_use": coin(0.0),
        "minecraft:projectile_spread": coin(20.0),
    });
    with_ammo_enchantments(&[("order", &order)], |game| {
        let mut bow = ItemStack::new("minecraft:bow", 1);
        bow.enchant("ammo_test:order", 1);
        *game.held_mut() = Some(bow);
        game.inventory[9] = Some(ItemStack::new("minecraft:arrow", 4));
        game.yaw = 37.0;
        let (ammo_draw, spread_draw) = loop {
            let mut probe = game.world.random.clone();
            let ammo = probe.next_float();
            let spread = probe.next_float();
            if (ammo < 0.5) != (spread < 0.5) {
                break (ammo, spread);
            }
            game.world.random.next_float();
        };
        let bow = game.held().unwrap().clone();
        let before = game.creatures.projectiles.len();
        game.release_bow(&bow, 20);
        let arrows = &game.creatures.projectiles[before..];
        assert_eq!(arrows.len(), 3, "the count sets three arrows");
        let free = ammo_draw < 0.5;
        assert_eq!(
            game.inventory[9].as_ref().map(|s| s.count),
            Some(if free { 4 } else { 3 }),
            "the ammo_use coin was the first draw"
        );
        assert_eq!(
            arrows[0].arrow.as_ref().expect("an arrow").pickup,
            if free {
                Pickup::CreativeOnly
            } else {
                Pickup::Allowed
            }
        );
        let want_spread = if spread_draw < 0.5 { 20.0 } else { 0.0 };
        let headings: Vec<f32> = arrows.iter().map(heading).collect();
        let yaw = game.yaw;
        for (i, want) in [0.0f32, -want_spread, want_spread].into_iter().enumerate() {
            let mut off = (headings[i] - yaw + 180.0) % 360.0;
            if off < 0.0 {
                off += 360.0;
            }
            let off = off - 180.0;
            assert!(
                (off - want).abs() < 1.5,
                "arrow {i} at {off} degrees, want {want} (spread coin second): {headings:?}"
            );
        }
    });
}

/// `ProjectileWeaponItem.shoot` runs only for a non-empty drawn list: with
/// a projectile count of 0, or an `ammo_use` over the stack drawing no
/// first arrow, the spread effect is never evaluated — its
/// `random_chance` requirement does not draw from the level random. The
/// only level-random draw left in `releaseUsing` is the shoot sound's
/// pitch, so the random sits exactly one float past its start.
#[test]
#[ignore = "daily"]
fn a_bows_spread_is_not_drawn_when_no_arrow_leaves() {
    use horizon_core::random::RandomSource;
    let spread = serde_json::json!([{
        "requirements": {"type": "minecraft:random_chance", "chance": 1.0},
        "effect": {"type": "minecraft:set", "value": 20.0}
    }]);
    let over = serde_json::json!({
        "minecraft:ammo_use": [{
            "effect": {"type": "minecraft:set", "value": 99.0}
        }],
        "minecraft:projectile_spread": spread,
    });
    let zero = serde_json::json!({
        "minecraft:projectile_count": [{
            "effect": {"type": "minecraft:set", "value": 0.0}
        }],
        "minecraft:ammo_use": [{
            "requirements": {"type": "minecraft:random_chance", "chance": 1.0},
            "effect": {"type": "minecraft:set", "value": 0.0}
        }],
        "minecraft:projectile_spread": spread,
    });
    with_ammo_enchantments(&[("over", &over), ("zero", &zero)], |game| {
        for enchantment in ["ammo_test:over", "ammo_test:zero"] {
            let mut bow = ItemStack::new("minecraft:bow", 1);
            bow.enchant(enchantment, 1);
            *game.held_mut() = Some(bow);
            game.inventory[9] = Some(ItemStack::new("minecraft:arrow", 4));
            let mut expected = game.world.random.clone();
            expected.next_float();
            let bow = game.held().unwrap().clone();
            let before = game.creatures.projectiles.len();
            game.release_bow(&bow, 20);
            assert_eq!(
                game.creatures.projectiles.len(),
                before,
                "{enchantment} draws no arrow"
            );
            assert_eq!(
                game.inventory[9].as_ref().map(|s| s.count),
                Some(4),
                "{enchantment} uses no arrow"
            );
            assert_eq!(
                game.world.random.next_long(),
                expected.next_long(),
                "{enchantment}: only the shoot-sound pitch may draw"
            );
        }
    });
}

#[test]
#[ignore = "daily"]
fn bow_draw_consumes_the_arrow_before_the_durability_reward() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let mut resources = None;
    let mut game = game_with_player(&root, &mut resources);
    game.creative = false;
    let world = tempfile::tempdir().unwrap();
    game.world_root = world.path().to_path_buf();
    let pack = world.path().join("datapacks/ammo");
    let data = pack.join("data/test");
    std::fs::create_dir_all(data.join("advancement")).unwrap();
    std::fs::create_dir_all(data.join("function")).unwrap();
    std::fs::write(
        pack.join("pack.mcmeta"),
        r#"{"pack":{"description":"bow reward"}}"#,
    )
    .unwrap();
    std::fs::write(
        data.join("advancement/wear.json"),
        r#"{"criteria":{"worn":{"trigger":"minecraft:item_durability_changed"}},
            "rewards":{"function":"test:replace"}}"#,
    )
    .unwrap();
    std::fs::write(
        data.join("function/replace.mcfunction"),
        "item replace entity @s weapon.offhand with minecraft:stick 2\n",
    )
    .unwrap();
    let tags = pack.join("data/minecraft/tags/item");
    std::fs::create_dir_all(&tags).unwrap();
    std::fs::write(tags.join("arrows.json"), r#"{"values":["minecraft:bow"]}"#).unwrap();
    game.open_world_datapacks(&[]).unwrap();
    game.adv.tree = horizon_client::advancements::Tree::load(&pack.join("data")).into();

    let mut bow = ItemStack::new("minecraft:bow", 1);
    bow.enchant("minecraft:multishot", 1);
    *game.held_mut() = Some(bow.clone());
    game.offhand = Some(ItemStack::new("minecraft:arrow", 1));
    game.inventory[9] = Some(ItemStack::new("minecraft:arrow", 4));
    let mut expected = game.inventory.clone();
    bow.damage = 3;
    expected[game.selected] = Some(bow);

    game.release_bow(&game.held().unwrap().clone(), 20);

    assert_eq!(game.offhand, Some(ItemStack::new("minecraft:stick", 2)));
    assert_eq!(game.inventory, expected);
    assert_eq!(game.creatures.projectiles.len(), 3);

    // With sticks in the off hand, the tagged bow itself is picked before
    // the spare arrows. An empty weapon ends the volley after the first shot.
    let before = game.creatures.projectiles.len();
    game.release_bow(&game.held().unwrap().clone(), 20);
    assert!(game.held().is_none());
    assert_eq!(game.creatures.projectiles.len() - before, 1);
}

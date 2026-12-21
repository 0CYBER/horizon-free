use super::super::api_values::test_snapshot;
use super::super::native_entity_refs::tests::with_game;
use super::*;
use horizon_client::motion::PlayerMotion;
use horizon_core::geometry::{Aabb, Vec3};
use horizon_core::random::RandomSource;

fn actor(game: &mut Game<'_>) -> mod_api::LivingRef {
    game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
    crate::game::native_entity_refs::tests::bind_local_player(game, 20, 123);
    mod_api::LivingRef::new(game.entity(20).unwrap())
}
fn resource(stack: &ItemStack) -> mod_api::ItemResource {
    mod_api::ItemResource::of(&test_snapshot(stack))
}
fn patch(stack: &mut ItemStack, id: &str, value: serde_json::Value) {
    stack
        .data_mut()
        .set_other(id, Some(horizon_client::scoreboard::json_to_tag(&value)));
}

#[test]
fn stack_combat_random_preview_repeats_without_consuming_attack_rng() {
    use horizon_core::random::LegacyRandom;
    use horizon_items::enchant::{EffectContext, Enchantments};
    let definition = serde_json::json!({
        "max_level": 1,
        "effects": {"minecraft:damage": [{
            "requirements": {"condition": "minecraft:random_chance", "chance": 0.5},
            "effect": {"type": "minecraft:add", "value": 5.0}
        }]}
    });
    let enchantments = Enchantments::default()
        .with_entries([("test:random_damage", &definition)])
        .unwrap()
        .unwrap();
    let mut stack = ItemStack::new("minecraft:diamond_sword", 1);
    stack.enchant("test:random_damage", 1);
    for (seed, expected) in [(0, 0.0), (4096, 5.0)] {
        let mut live = LegacyRandom::new(seed);
        let ctx = EffectContext::default();
        for _ in 0..3 {
            assert_eq!(
                stack_attack_bonus_preview(&enchantments, &stack, &ctx, &live, 7.0),
                expected
            );
        }
        // The actual attack still sees the first random draw after all previews.
        assert_eq!(
            super::super::enchant_effects::stack_enchanted_damage(
                &enchantments,
                &stack,
                &ctx,
                &mut live,
                7.0
            ) - 7.0,
            expected
        );
    }
}

#[test]
#[ignore = "daily"]
fn stack_combat_queries_match_attacks_and_preserve_equipment_and_rng() {
    with_game(|game| {
        let attacker = actor(game);
        let target = attacker.entity();
        let sword = ItemStack::new("minecraft:diamond_sword", 1);
        game.inventory[game.selected] = Some(sword.clone());
        let plain = resource(&sword);
        assert_eq!(
            plain.attack_damage_bonus(game, attacker, target, 7.0),
            Some(0.0)
        );
        assert_eq!(
            plain
                .damage_source(game, attacker)
                .unwrap()
                .damage_type
                .to_string(),
            "minecraft:player_attack"
        );
        let range = plain.entity_attack_range(game, attacker).unwrap();
        assert_eq!((range.min, range.max, range.hitbox_margin), (0.0, 3.0, 0.0));
        let mut weapon = sword.clone();
        weapon.enchant("minecraft:sharpness", 3);
        let enchanted = resource(&weapon);
        let mut random = game.world.random.clone();
        assert_eq!(
            enchanted.attack_damage_bonus(game, attacker, target, 7.0),
            Some(2.0)
        );
        assert_eq!(game.world.random.next_float(), random.next_float());
        assert_eq!(
            game.held().unwrap().enchantments().len(),
            0,
            "query did not equip the weapon"
        );
        game.inventory[game.selected] = Some(weapon.clone());
        assert_eq!(
            enchanted
                .attack_damage_bonus(game, attacker, target, 7.0)
                .unwrap(),
            game.enchanted_damage("minecraft:player", 7.0, Some(target.id())) - 7.0
        );
        patch(
            &mut weapon,
            "!minecraft:enchantments",
            serde_json::json!({}),
        );
        // Explicit removal is tested on a stack without a simultaneous positive override.
        weapon.data_mut().enchantments.clear();
        assert_eq!(
            resource(&weapon).attack_damage_bonus(game, attacker, target, 7.0),
            Some(0.0)
        );

        let mut spear = ItemStack::new("minecraft:wooden_spear", 1);
        patch(
            &mut spear,
            "minecraft:attack_range",
            serde_json::json!({"min_reach": 2.0, "max_reach": 4.5, "hitbox_margin": 0.125}),
        );
        let range = resource(&spear)
            .entity_attack_range(game, attacker)
            .unwrap();
        assert_eq!(
            (range.min, range.max, range.hitbox_margin),
            (2.0, 4.5, 0.125)
        );
        game.inventory[game.selected] = Some(spear.clone());
        let eye = game.eye_position().unwrap();
        for distance in [1.875, 4.625, 7.625, 7.626] {
            let box_ = Aabb::new(
                Vec3::new(eye[0] - 0.3, eye[1] - 1.0, eye[2] + distance),
                Vec3::new(eye[0] + 0.3, eye[1] + 1.0, eye[2] + distance + 0.6),
            );
            assert_eq!(
                game.within_attack_range(&box_),
                range.contains(distance, 3.0)
            );
        }
        spear.data_mut().set_other("minecraft:attack_range", None);
        patch(&mut spear, "!minecraft:attack_range", serde_json::json!({}));
        assert_eq!(
            resource(&spear)
                .entity_attack_range(game, attacker)
                .unwrap(),
            plain.entity_attack_range(game, attacker).unwrap()
        );

        let mut mace = ItemStack::new("minecraft:mace", 1);
        mace.enchant("minecraft:density", 2);
        game.player.as_mut().unwrap().fall_distance = 4.0;
        let preview = resource(&mace);
        assert_eq!(
            preview
                .damage_source(game, attacker)
                .unwrap()
                .damage_type
                .to_string(),
            "minecraft:mace_smash"
        );
        assert_eq!(
            preview.attack_damage_bonus(game, attacker, target, 6.0),
            Some(18.0)
        );
        game.inventory[game.selected] = Some(mace.clone());
        assert_eq!(game.smash_damage_bonus("minecraft:player", None), 18.0);
        patch(
            &mut mace,
            "minecraft:damage_type",
            serde_json::json!("minecraft:magic"),
        );
        let overridden = resource(&mace).damage_source(game, attacker).unwrap();
        assert_eq!(overridden.damage_type.to_string(), "minecraft:magic");
        assert_eq!(overridden.direct, Some(target));
        assert_eq!(overridden.causing, Some(target));
        game.inventory[game.selected] = Some(mace);
        assert_eq!(
            super::super::creatures::source_damage_type(game.attack_source([0.0; 3])),
            "minecraft:magic"
        );

        let kind = game
            .res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone();
        game.mobs
            .push(horizon_client::mobs::Mob::new(21, kind, Vec3::ZERO, 0.0));
        let zombie = mod_api::LivingRef::new(game.entity(21).unwrap());
        assert_eq!(
            plain
                .damage_source(game, zombie)
                .unwrap()
                .damage_type
                .to_string(),
            "minecraft:mob_attack"
        );
        assert_eq!(plain.entity_attack_range(game, zombie).unwrap().max, 3.0);
        let mob_spear = resource(&ItemStack::new("minecraft:wooden_spear", 1))
            .entity_attack_range(game, zombie)
            .unwrap();
        assert_eq!(
            (mob_spear.min, mob_spear.max, mob_spear.hitbox_margin),
            (1.0, 2.25, 0.125)
        );
        assert_eq!(
            enchanted.attack_damage_bonus(game, zombie, target, 7.0),
            Some(2.0)
        );
        let stale =
            mod_api::LivingRef::new(mod_api::EntityRef::new(mod_api::WorldEpoch::new(999), 20));
        assert!(plain.entity_attack_range(game, stale).is_none());
        assert!(plain.damage_source(game, stale).is_none());
        assert!(
            plain
                .attack_damage_bonus(game, stale, target, 1.0)
                .is_none()
        );
        assert!(
            plain
                .attack_damage_bonus(game, attacker, stale.entity(), 1.0)
                .is_none()
        );
    });
}

#[test]
#[ignore = "daily"]
fn stack_combat_immunity_honors_default_override_tag_and_removal() {
    with_game(|game| {
        let attacker = actor(game);
        let mut stack = ItemStack::new("minecraft:netherite_chestplate", 1);
        let mut source = resource(&stack).damage_source(game, attacker).unwrap();
        source.damage_type = mod_api::Identifier::parse("minecraft:lava").unwrap();
        assert_eq!(resource(&stack).can_be_hurt_by(game, &source), Some(false));
        assert_eq!(
            game.stack_can_be_hurt_by(&stack, "minecraft:lava"),
            Some(false)
        );
        source.damage_type = mod_api::Identifier::parse("minecraft:cactus").unwrap();
        assert_eq!(resource(&stack).can_be_hurt_by(game, &source), Some(true));
        patch(
            &mut stack,
            "minecraft:damage_resistant",
            serde_json::json!({"types": ["minecraft:cactus"]}),
        );
        assert_eq!(resource(&stack).can_be_hurt_by(game, &source), Some(false));
        assert_eq!(
            game.stack_can_be_hurt_by(&stack, "minecraft:cactus"),
            Some(false)
        );
        source.damage_type = mod_api::Identifier::parse("minecraft:lava").unwrap();
        assert_eq!(resource(&stack).can_be_hurt_by(game, &source), Some(true));
        patch(
            &mut stack,
            "minecraft:damage_resistant",
            serde_json::json!({"types": "#minecraft:is_fire"}),
        );
        assert_eq!(resource(&stack).can_be_hurt_by(game, &source), Some(false));
        stack
            .data_mut()
            .set_other("minecraft:damage_resistant", None);
        patch(
            &mut stack,
            "!minecraft:damage_resistant",
            serde_json::json!({}),
        );
        assert_eq!(resource(&stack).can_be_hurt_by(game, &source), Some(true));
        source.damage_type = mod_api::Identifier::parse("test:unknown").unwrap();
        assert_eq!(resource(&stack).can_be_hurt_by(game, &source), None);
    });
}
#[test]
#[ignore = "daily"]
fn stack_combat_prototype_overrides_and_removals_match_attacks() {
    with_game(|game| {
        let attacker = actor(game);
        let target = attacker.entity();
        let prototypes = std::sync::Arc::make_mut(
            &mut std::sync::Arc::get_mut(&mut game.pack.item_renderer)
                .expect("fixture owns its renderer")
                .models
                .prototypes,
        );
        let prototype = prototypes
            .get_mut("minecraft:diamond_sword")
            .unwrap()
            .as_object_mut()
            .unwrap();
        prototype.insert(
            "minecraft:enchantments".into(),
            serde_json::json!({"minecraft:sharpness": 3}),
        );
        prototype.insert(
            "minecraft:damage_type".into(),
            serde_json::json!("minecraft:magic"),
        );
        let mut sword = ItemStack::new("minecraft:diamond_sword", 1);
        let defaults = resource(&sword);
        assert_eq!(
            defaults.attack_damage_bonus(game, attacker, target, 7.0),
            Some(2.0)
        );
        assert_eq!(
            defaults
                .damage_source(game, attacker)
                .unwrap()
                .damage_type
                .to_string(),
            "minecraft:magic"
        );
        game.inventory[game.selected] = Some(sword.clone());
        assert_eq!(
            game.enchanted_damage("minecraft:player", 7.0, Some(target.id())),
            9.0
        );
        assert_eq!(
            super::super::creatures::source_damage_type(game.attack_source([0.0; 3])),
            "minecraft:magic"
        );
        patch(&mut sword, "!minecraft:enchantments", serde_json::json!({}));
        patch(&mut sword, "!minecraft:damage_type", serde_json::json!({}));
        let removed = resource(&sword);
        assert_eq!(
            removed.attack_damage_bonus(game, attacker, target, 7.0),
            Some(0.0)
        );
        assert_eq!(
            removed
                .damage_source(game, attacker)
                .unwrap()
                .damage_type
                .to_string(),
            "minecraft:player_attack"
        );
        game.inventory[game.selected] = Some(sword);
        assert_eq!(
            game.enchanted_damage("minecraft:player", 7.0, Some(target.id())),
            7.0
        );
        assert_eq!(
            super::super::creatures::source_damage_type(game.attack_source([0.0; 3])),
            "minecraft:player_attack"
        );
    });
}

#[test]
fn stack_knockback_preview_uses_both_cloned_streams_and_source_and_motion_predicates() {
    use horizon_core::random::{EntityRandom, LegacyRandom, LevelRandom};
    use horizon_items::enchant::{EffectContext, Enchantments};
    let definition = serde_json::json!({
        "max_level": 1,
        "effects": {"minecraft:knockback": [{
            "requirements": {
                "condition": "minecraft:all_of",
                "terms": [
                    {"condition": "minecraft:random_chance", "chance": 0.5},
                    {
                        "condition": "minecraft:damage_source_properties",
                        "predicate": {
                            "is_direct": false,
                            "direct_entity": {"type": "minecraft:arrow"},
                            "source_entity": {
                                "type": "minecraft:player",
                                "minecraft:movement": {"fall_distance": {"min": 2.0}}
                            }
                        }
                    },
                    {
                        "condition": "minecraft:entity_properties",
                        "entity": "this",
                        "predicate": {
                            "type": "minecraft:zombie",
                            "minecraft:movement": {"fall_distance": {"min": 1.0}}
                        }
                    }
                ]
            },
            "effect": {"type": "minecraft:remove_binomial", "chance": 0.5}
        }]}
    });
    let enchantments = Enchantments::default()
        .with_entries([("test:dual_stream_kb", &definition)])
        .unwrap()
        .unwrap();
    let mut stack = ItemStack::new("minecraft:bow", 1);
    stack.enchant("test:dual_stream_kb", 1);
    let matching = EffectContext {
        this: Some("minecraft:zombie"),
        attacker: Some("minecraft:player"),
        direct_attacker: Some("minecraft:arrow"),
        is_direct: false,
        this_motion: Some((1.5, false)),
        attacker_motion: Some((2.5, false)),
        direct_motion: Some((0.0, false)),
        ..Default::default()
    };
    for seed in 0..16_i64 {
        let level_live = LevelRandom::for_level(LegacyRandom::new(seed));
        let victim_live = EntityRandom::own(LegacyRandom::new(seed.wrapping_add(999)));
        // Independent expected value: level stream gates requirement, victim stream runs remove_binomial.
        let mut expected_level = level_live.clone();
        let mut expected_victim = victim_live.clone();
        let expected = if expected_level.next_float() < 0.5 {
            let mut removed = 0;
            for _ in 0..4 {
                if expected_victim.next_float() < 0.5 {
                    removed += 1;
                }
            }
            4.0 - removed as f32
        } else {
            4.0
        };
        let first = super::super::enchant_effects::stack_enchanted_knockback(
            &enchantments,
            &stack,
            &matching,
            &mut level_live.clone(),
            &mut victim_live.clone(),
            4.0,
        );
        let repeat = super::super::enchant_effects::stack_enchanted_knockback(
            &enchantments,
            &stack,
            &matching,
            &mut level_live.clone(),
            &mut victim_live.clone(),
            4.0,
        );
        assert_eq!(first, expected);
        assert_eq!(repeat, first);
    }
    // Each failing predicate side leaves base unchanged.
    for mismatched in [
        EffectContext {
            is_direct: true,
            ..matching
        },
        EffectContext {
            direct_attacker: Some("minecraft:player"),
            ..matching
        },
        EffectContext {
            attacker: Some("minecraft:skeleton"),
            ..matching
        },
        EffectContext {
            attacker_motion: Some((1.0, false)),
            ..matching
        },
        EffectContext {
            this_motion: Some((0.5, false)),
            ..matching
        },
    ] {
        let mut l = LevelRandom::for_level(LegacyRandom::new(4096));
        let mut v = EntityRandom::own(LegacyRandom::new(7));
        assert_eq!(
            super::super::enchant_effects::stack_enchanted_knockback(
                &enchantments,
                &stack,
                &mismatched,
                &mut l,
                &mut v,
                4.0,
            ),
            4.0
        );
    }
}

#[test]
#[ignore = "daily"]
fn modify_knockback_matches_real_hit_preserves_rng_and_refuses_invalid_handles() {
    use horizon_core::random::{EntityRandom, LegacyRandom};
    with_game(|game| {
        let attacker = actor(game);
        let player = attacker.entity();
        let kind = game
            .res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone();
        let mut mob = horizon_client::mobs::Mob::new(21, kind, Vec3::ZERO, 0.0);
        mob.random = EntityRandom::own(LegacyRandom::new(2026));
        game.mobs.push(mob);
        let zombie = game.entity(21).unwrap();

        let plain = ItemStack::new("minecraft:diamond_sword", 1);
        game.inventory[game.selected] = Some(plain.clone());
        let mut kb_sword = plain.clone();
        kb_sword.enchant("minecraft:knockback", 2);
        let kb_res = resource(&kb_sword);

        let mut world_before = game.world.random.clone();
        let mut victim_before = game.mobs[0].random.clone();
        // Preview against zombie with Knockback II: base 1.5 -> 3.5; causing falls back to direct.
        let preview = kb_res
            .modify_knockback(
                game,
                zombie,
                "minecraft:player_attack",
                Some(player),
                None,
                1.5,
            )
            .expect("knockback preview");
        assert_eq!(preview, 3.5);
        // Neither live RNG stream advanced, and the queried stack was not equipped.
        assert_eq!(game.world.random.next_float(), world_before.next_float());
        assert_eq!(game.mobs[0].random.next_float(), victim_before.next_float());
        assert_eq!(game.held().unwrap().enchantments().len(), 0);

        // Real hit path with the same Knockback II sword matches the preview (base 0.0 -> 2.0; extra_knockback halves it).
        game.inventory[game.selected] = Some(kb_sword.clone());
        let (real_extra, _) = game.extra_knockback("minecraft:zombie", Some([0.0; 3]), 1.0);
        let preview_zero = kb_res
            .modify_knockback(
                game,
                zombie,
                "minecraft:player_attack",
                Some(player),
                Some(player),
                0.0,
            )
            .unwrap();
        assert_eq!(preview_zero * 0.5, real_extra);

        // Stale direct/causing handles count as absent (is_direct = true when both absent).
        let stale = mod_api::EntityRef::new(mod_api::WorldEpoch::new(999), 20);
        assert_eq!(
            kb_res.modify_knockback(
                game,
                zombie,
                "minecraft:player_attack",
                Some(stale),
                Some(stale),
                1.0
            ),
            Some(3.0)
        );
        // Component removal (!minecraft:enchantments) strips the enchantment from the effective stack.
        let mut stripped = kb_sword.clone();
        patch(
            &mut stripped,
            "!minecraft:enchantments",
            serde_json::json!({}),
        );
        stripped.data_mut().enchantments.clear();
        assert_eq!(
            resource(&stripped).modify_knockback(
                game,
                zombie,
                "minecraft:player_attack",
                Some(player),
                None,
                1.0,
            ),
            Some(1.0)
        );

        // Stale victim and unregistered damage type are refused.
        assert_eq!(
            kb_res.modify_knockback(
                game,
                stale,
                "minecraft:player_attack",
                Some(player),
                None,
                1.0
            ),
            None
        );
        assert_eq!(
            kb_res.modify_knockback(game, zombie, "demo:no_such_damage", Some(player), None, 1.0),
            None
        );

        // Entities in another level (after switching to the Nether) are refused.
        let back = game
            .enter_command_level(crate::game::Dim::Nether)
            .expect("enter nether");
        assert_eq!(
            kb_res.modify_knockback(game, zombie, "minecraft:player_attack", None, None, 1.0),
            None
        );
        assert_eq!(
            kb_res.modify_knockback(
                game,
                player,
                "minecraft:player_attack",
                Some(zombie),
                None,
                1.0
            ),
            None
        );
        assert_eq!(
            kb_res.modify_knockback(
                game,
                player,
                "minecraft:player_attack",
                None,
                Some(zombie),
                1.0
            ),
            None
        );
        game.enter_command_level(back);
    });
}

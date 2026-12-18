use crate::game::native_entity_refs::tests::with_game;
use horizon_client::{
    items::ItemStack,
    mobs::finalize::{OFFHAND, item_stack},
};
use horizon_gameplay::mob_level::MobLevel;

fn stack(sword: bool) -> ItemStack {
    horizon_items::item_data::parse_stack(if sword {
        r#"{id:"minecraft:golden_sword",count:1,components:{"minecraft:custom_name":"Blade","minecraft:enchantments":{"minecraft:sharpness":3}}}"#
    } else {
        r#"{id:"minecraft:gold_ingot",count:1,components:{"minecraft:custom_name":"Tribute"}}"#
    }).unwrap().unwrap()
}

#[test]
#[ignore = "daily"]
fn paused_piglin_only_notices_gold_on_resume() {
    use crate::game::native_entity_refs::tests::prepare_entity_ticking_neighborhood;
    use horizon_core::position::ChunkPos;

    mod_platform::testing::with_mods(Vec::new().into(), || {
        with_game(|g| {
            g.options.dedicated = Some(Vec::new());
            g.build_registries();
            g.set_allow_commands(true);
            g.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            g.block_ticks.add_empty_chunk(ChunkPos::new(0, 0)).unwrap();
            prepare_entity_ticking_neighborhood(g, ChunkPos::new(0, 0));
            for command in [
                "tick freeze",
                "forceload add 0 0 15 15",
                "fill 0 99 0 15 99 15 stone",
                "summon piglin 2.5 100 2.5 {PersistenceRequired:1b}",
            ] {
                assert!(g.run_command(command), "{command}");
            }
            g.spawn_item(stack(false), [7.5, 100.0, 2.5], [0.0; 3], 0);
            for paused in [true, false] {
                g.mobs[0].ai.ai_paused = paused;
                assert!(g.run_command("tick step 1"));
                g.tick_server(false).unwrap();
                let m = &g.mobs[0];
                assert_eq!(m.extra.piglin.seen_admire > 0, !paused);
                assert_eq!(m.extra.point.is_some(), !paused);
                assert_eq!(m.extra.counter2, i32::from(!paused));
            }
        })
    });
}

#[test]
#[ignore = "daily"]
fn piglin_admire_preserves_components_on_death_and_finish() {
    mod_platform::testing::with_mods(Vec::new().into(), || {
        with_game(|g| {
            g.build_registries();
            let loot = horizon_world::loot::LootData::load(
                &g.options.resources,
                &Default::default(),
                g.res.item_defaults(),
            )
            .unwrap();
            g.server_loot.set(Some(std::sync::Arc::new(loot)));
            g.set_allow_commands(true);
            g.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            for sword in [true, false] {
                g.mobs.clear();
                g.dropped.clear();
                assert!(
                    g.run_command("summon minecraft:piglin 0 100 0 {IsImmuneToZombification:1b}")
                );
                g.mobs[0].extra.set_main_hand(None);
                g.mobs[0].extra.age = 0;
                let expected = stack(sword);
                if sword {
                    let id = g.mobs[0].id;
                    g.creatures.ticked.insert(id);
                    g.spawn_item(expected.clone(), [0.0, 100.0, 0.0], [0.0; 3], 0);
                    g.piglin_pickups();
                } else {
                    assert!(g.give_piglin(0, &expected));
                }
                let held = item_stack(&g.mobs[0], OFFHAND).unwrap();
                assert!(held.same_item_same_components(&expected));
                assert_eq!(held.count, 1);
                let corpse = g.mobs[0].clone();
                g.mob_died(&corpse);
                assert!(g.dropped.iter().any(|d| d.stack.count == 1 && d.stack.same_item_same_components(&expected)));
                if sword {
                    let id = g.mobs[0].id;
                    g.finish_admiring(id);
                    let kept = item_stack(&g.mobs[0], 0).unwrap();
                    assert!(kept.same_item_same_components(&expected));
                    assert_eq!(kept.count, 1);
                }
            }
        })
    });
}

#[test]
#[ignore = "daily"]
fn piglin_admire_hit_keeps_baby_gold_and_cancels_adult_barter() {
    mod_platform::testing::with_mods(Vec::new().into(), || {
        with_game(|g| {
            g.build_registries();
            let loot = horizon_world::loot::LootData::load(
                &g.options.resources,
                &Default::default(),
                g.res.item_defaults(),
            )
            .unwrap();
            g.server_loot.set(Some(std::sync::Arc::new(loot)));
            g.set_allow_commands(true);
            g.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            for baby in [true, false] {
                g.mobs.clear();
                g.dropped.clear();
                assert!(
                    g.run_command("summon minecraft:piglin 0 100 0 {IsImmuneToZombification:1b}")
                );
                g.mobs[0].extra.age = if baby { -24000 } else { 0 };
                g.mobs[0].extra.set_main_hand(None);
                let id = g.mobs[0].id;
                g.creatures.ticked.insert(id);
                g.spawn_item(
                    ItemStack::new("minecraft:gold_ingot", 1),
                    [0.0, 100.0, 0.0],
                    [0.0; 3],
                    0,
                );
                g.piglin_pickups();
                assert!(item_stack(&g.mobs[0], OFFHAND).is_some());
                horizon_client::mobs::ai::after_hurt(
                    &mut g.mobs[0],
                    &horizon_client::mobs::Damage::player([1.0, 100.0, 0.0]),
                );
                let events = std::mem::take(&mut g.mobs[0].outbox);
                g.handle_mob_events(events).unwrap();
                assert!(item_stack(&g.mobs[0], OFFHAND).is_none());
                assert_eq!(
                    g.mobs[0].extra.main_hand_id(),
                    baby.then_some("minecraft:gold_ingot")
                );
                assert!(g.dropped.is_empty());
            }
        })
    });
}

#[test]
#[ignore = "daily"]
fn piglin_inside_scaffolding_sees_gold_outside_reach() {
    mod_platform::testing::with_mods(Vec::new().into(), || {
        with_game(|g| {
            g.build_registries();
            let loot = horizon_world::loot::LootData::load(
                &g.options.resources,
                &Default::default(),
                g.res.item_defaults(),
            )
            .unwrap();
            g.server_loot.set(Some(std::sync::Arc::new(loot)));
            g.set_allow_commands(true);
            g.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            assert!(g.run_command("setblock 0 99 0 minecraft:stone"));
            assert!(g.run_command("setblock 0 100 0 minecraft:scaffolding"));
            assert!(g.run_command("setblock 1 98 0 minecraft:stone"));

            assert!(
                g.run_command("summon minecraft:piglin 0.5 100 0.5 {IsImmuneToZombification:1b}")
            );
            g.mobs[0].extra.set_main_hand(None);
            g.mobs[0].extra.age = 0;
            let id = g.mobs[0].id;
            g.creatures.ticked.insert(id);
            g.spawn_item(
                ItemStack::new("minecraft:gold_ingot", 1),
                [1.95, 99.0, 0.5],
                [0.0; 3],
                0,
            );
            g.piglin_pickups();
            assert_eq!(
                g.mobs[0].extra.point,
                Some([1.95, 99.0, 0.5]),
                "piglin standing inside scaffolding should see gold outside immediate reach"
            );
        })
    });
}

/// `Piglin.wantsToPickUp`: a piglin saved with `CanPickUpLoot:0b` leaves gold on the ground.
#[test]
#[ignore = "daily"]
fn piglin_without_can_pick_up_loot_leaves_gold() {
    mod_platform::testing::with_mods(Vec::new().into(), || {
        with_game(|g| {
            g.build_registries();
            g.set_allow_commands(true);
            g.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            for (nbt, takes) in [("CanPickUpLoot:0b,", false), ("", true)] {
                g.mobs.clear();
                g.dropped.clear();
                let cmd =
                    format!("summon minecraft:piglin 0 100 0 {{{nbt}IsImmuneToZombification:1b}}");
                assert!(g.run_command(&cmd));
                g.mobs[0].extra.set_main_hand(None);
                let id = g.mobs[0].id;
                g.creatures.ticked.insert(id);
                let gold = ItemStack::new("minecraft:gold_ingot", 1);
                g.spawn_item(gold, [0.0, 100.0, 0.0], [0.0; 3], 0);
                g.piglin_pickups();
                assert_eq!(item_stack(&g.mobs[0], OFFHAND).is_some(), takes, "{nbt}");
                assert_eq!(g.dropped.is_empty(), takes, "{nbt}");
            }
        })
    });
}

/// A piglin picks up a wanted item within reach even without line of sight (#20557).
#[test]
#[ignore = "daily"]
fn piglin_picks_up_wanted_item_in_reach_without_line_of_sight() {
    mod_platform::testing::with_mods(Vec::new().into(), || {
        with_game(|g| {
            g.build_registries();
            g.set_allow_commands(true);
            g.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            g.mobs.clear();
            g.dropped.clear();
            assert!(
                g.run_command("summon minecraft:piglin 1.5 64 1.5 {IsImmuneToZombification:1b}")
            );
            g.mobs[0].extra.set_main_hand(None);
            let id = g.mobs[0].id;
            g.creatures.ticked.insert(id);

            // Block line of sight with a stone pillar between the piglin and the item.
            let stone = g
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            g.world.set(1, 64, 1, stone).unwrap();
            g.world.set(1, 65, 1, stone).unwrap();

            // Spawn gold ingot at 0.875, 65.0, 0.875 (within 1.3 reach of 1.5, 64.0, 1.5).
            g.spawn_item(
                ItemStack::new("minecraft:gold_ingot", 1),
                [0.875, 65.0, 0.875],
                [0.0; 3],
                0,
            );

            // Verify line of sight from piglin eye to item is obstructed.
            let w = g.mob_world();
            let eye = horizon_core::geometry::Vec3::new(1.5, g.mobs[0].eye_y(), 1.5);
            let at = horizon_core::geometry::Vec3::new(0.875, 65.0 + 0.2125, 0.875);
            assert!(
                !w.line_of_sight(eye, at),
                "line of sight should be obstructed"
            );

            // Piglin should still pick up the item because it is in reach (#20557).
            g.piglin_pickups();
            assert!(item_stack(&g.mobs[0], OFFHAND).is_some());
            assert!(g.dropped.is_empty());
        })
    });
}

/// `Mob.aiStep` pickup reach (#20559): a piglin whose brain did not turn this
/// tick (NoAI, paused, or a DAB-skipped turn) still takes a wanted item whose
/// box overlaps its box grown by (1, 0, 1), and leaves one that does not --
/// sideways, above its head, and below its feet. Sensing an item stays with
/// the brain turn (paused_piglin_only_notices_gold_on_resume).
#[test]
#[ignore = "daily"]
fn a_piglin_without_a_brain_turn_picks_up_by_box_reach() {
    use horizon_core::geometry::Vec3;

    mod_platform::testing::with_mods(Vec::new().into(), || {
        with_game(|g| {
            g.build_registries();
            g.set_allow_commands(true);
            g.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            // (piglin feet, item position, takes): centres may be up to
            // width/2 + 1 + 0.125 apart sideways, and the item's box may lie
            // from 0.25 below the feet to the mob's height above them.
            for (piglin, item, takes) in [
                ([0.5, 100.0, 0.5], [1.85, 100.0, 0.5], true),
                ([0.5, 100.0, 0.5], [2.0, 100.0, 0.5], false),
                ([0.5, 100.0, 0.5], [1.5, 101.5, 0.5], true),
                ([0.5, 100.5, 0.5], [1.5, 100.0, 0.5], false),
            ] {
                g.mobs.clear();
                g.dropped.clear();
                assert!(
                    g.run_command("summon minecraft:piglin 0 100 0 {IsImmuneToZombification:1b}")
                );
                g.mobs[0].extra.set_main_hand(None);
                g.mobs[0].position = Vec3::new(piglin[0], piglin[1], piglin[2]);
                g.mobs[0].no_ai = true;
                g.mobs[0].age = 10;
                assert_ne!(g.mobs[0].extra.piglin.brain_tick, g.mobs[0].age);
                let id = g.mobs[0].id;
                g.creatures.ticked.insert(id);
                g.spawn_item(ItemStack::new("minecraft:gold_ingot", 1), item, [0.0; 3], 0);
                g.piglin_pickups();
                assert_eq!(
                    item_stack(&g.mobs[0], OFFHAND).is_some(),
                    takes,
                    "piglin {piglin:?} item {item:?}"
                );
                assert_eq!(
                    g.dropped.is_empty(),
                    takes,
                    "piglin {piglin:?} item {item:?}"
                );
            }
        })
    });
}

/// `StopHoldingItemIfNoLongerAdmiring` re-reads the held stack's
/// `blocks_attacks` component: patched on, a gold ingot stays held; patched
/// off a shield (which blocks by default), it is put away like any other.
#[test]
#[ignore = "daily"]
fn a_piglin_keeps_an_off_hand_item_only_when_its_stack_blocks_attacks() {
    mod_platform::testing::with_mods(Vec::new().into(), || {
        with_game(|g| {
            g.build_registries();
            g.set_allow_commands(true);
            g.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            assert!(g.run_command("summon minecraft:piglin 0 100 0 {IsImmuneToZombification:1b}"));
            let id = g.mobs[0].id;
            let mut patched = ItemStack::new("minecraft:gold_ingot", 1);
            patched.data_mut().set_other(
                "minecraft:blocks_attacks",
                Some(horizon_core::nbt::Tag::Compound(Default::default())),
            );
            g.mobs[0]
                .extra
                .set_slot_stack(OFFHAND, Some(patched.clone()));
            g.finish_admiring(id);
            assert_eq!(
                item_stack(&g.mobs[0], OFFHAND).as_ref(),
                Some(&patched),
                "the patched-on stack stays held"
            );
            // A shield stack of two: kept held whole it would stay two, but
            // patched off it is put away and re-equipped as one (its
            // equippable slot is the off hand), so the count drops.
            let mut stripped = ItemStack::new("minecraft:shield", 2);
            stripped.data_mut().set_other(
                "!minecraft:blocks_attacks",
                Some(horizon_core::nbt::Tag::Compound(Default::default())),
            );
            g.mobs[0].extra.set_slot_stack(OFFHAND, Some(stripped));
            g.finish_admiring(id);
            let kept = item_stack(&g.mobs[0], OFFHAND).unwrap();
            assert_eq!(&*kept.item, "minecraft:shield");
            assert_eq!(
                kept.count, 1,
                "the patched-off shield was put away and re-equipped as one"
            );
        })
    });
}

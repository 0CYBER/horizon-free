//! What hurts, lights or slows the armor stands and experience orbs in it; the numbers are
//! vanilla 26.4.1's (`tools/command_exec_groups/hazard_blocks_non_living.py`).
use super::*;
use horizon_client::join_seq::JoinSeq;
use std::sync::Arc;

fn game(test: impl FnOnce(&mut Game<'_>)) {
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.build_registries();
        game.set_allow_commands(true);
        game.world
            .chunks
            .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
        assert!(game.run_command("fill 0 63 0 15 63 15 stone"));
        test(game);
    });
}

/// `CampfireBlock.entityInside` lights a stand, which then burns down and breaks;
/// `LavaCauldronBlock.entityInside` lights one for 15 seconds. An unlit campfire does nothing,
/// and Frost Walker boots refuse a lit one.
#[test]
#[ignore = "daily"]
fn campfires_and_lava_cauldrons_light_an_armor_stand() {
    let boots = "equipment:{feet:{id:\"minecraft:diamond_boots\",components:\
                 {\"minecraft:enchantments\":{\"minecraft:frost_walker\":2}}}}";
    for (block, nbt, fire) in [
        ("campfire", "", 100),
        ("soul_campfire", "", 100),
        ("campfire[lit=false]", "", 0),
        ("campfire", boots, 0),
        ("lava_cauldron", "", 300),
    ] {
        game(|game| {
            assert!(game.run_command(&format!("setblock 8 64 8 {block}")));
            assert!(game.run_command(&format!("summon armor_stand 8.5 64.5 8.5 {{{nbt}}}")));
            game.tick_armor_stands().unwrap();
            assert_eq!(game.armor_stands[0].fire_ticks, fire, "{block} {nbt}");
        });
    }
}

fn tick_orbs(game: &mut Game<'_>, ticks: u32) {
    for _ in 0..ticks {
        game.ordered.announced = JoinSeq::MAX;
        game.begin_ordered_ticks();
        game.run_ordered_ticks(JoinSeq::MAX, false).unwrap();
    }
}

/// `BaseFireBlock.entityInside` lights an orb and takes a point of its 5 health, two in soul fire.
#[test]
#[ignore = "daily"]
fn fire_burns_an_orb_away() {
    for (block, health) in [("fire", 4), ("soul_fire", 3)] {
        game(|game| {
            if block == "soul_fire" {
                assert!(game.run_command("setblock 8 63 8 soul_sand"));
            }
            assert!(game.run_command(&format!("setblock 8 64 8 {block}")));
            assert!(game.run_command("summon experience_orb 8.5 64.2 8.5 {Value:3}"));
            tick_orbs(game, 1);
            let orb = &game.orbs[0];
            assert_eq!((orb.health, orb.fire_ticks), (health, 160), "{block}");
            tick_orbs(game, 3);
            assert!(game.orbs.is_empty(), "{block}");
        });
    }
}

/// `Entity.checkInsideBlocks` walks the whole move, so a cactus still hurts the orb that leaves it.
#[test]
#[ignore = "daily"]
fn a_cactus_hurts_the_orb_that_leaves_it() {
    game(|game| {
        assert!(game.run_command("setblock 8 63 8 sand"));
        assert!(game.run_command("setblock 8 64 8 cactus"));
        assert!(
            game.run_command("summon experience_orb 7.8 64.2 8.5 {Value:3,Motion:[-0.5d,0d,0d]}")
        );
        tick_orbs(game, 1);
        let orb = &game.orbs[0];
        assert!(orb.position.x < 7.5);
        assert_eq!(orb.health, 4);
    });
}

/// `PowderSnowBlock`: an orb in it sinks 0.045 blocks a tick, and lands on the 0.9 high shape after a
/// fall of over 2.5 blocks.
#[test]
#[ignore = "daily"]
fn powder_snow_slows_an_orb_and_catches_a_long_fall() {
    for (nbt, ticks, y) in [
        ("fall_distance:0.0d", 4, 64.2909),
        ("fall_distance:3.0d,Motion:[0d,-0.6d,0d]", 1, 64.9),
    ] {
        game(|game| {
            assert!(game.run_command("setblock 8 64 8 powder_snow"));
            let height = if ticks == 1 { 65.2 } else { 64.5 };
            assert!(game.run_command(&format!(
                "summon experience_orb 8.5 {height} 8.5 {{Value:3,{nbt}}}"
            )));
            tick_orbs(game, ticks);
            let at = game.orbs[0].position.y;
            assert!((at - y).abs() < 1.0e-6, "{nbt}: {at}");
        });
    }
}

/// `InsideBlockEffectApplier.StepBasedCollector`: the blocks of a move act in the order it meets
/// them, so snow before the fire stays and leaves the orb burning.
#[test]
#[ignore = "daily"]
fn snow_puts_an_orb_out_only_after_the_fire() {
    for (near, far, fire, melts) in [
        ("powder_snow", "fire", 160, false),
        ("fire", "powder_snow", 0, true),
    ] {
        game(|game| {
            assert!(game.run_command(&format!("setblock 6 64 8 {near}")));
            assert!(game.run_command(&format!("setblock 7 64 8 {far}")));
            assert!(
                game.run_command("summon experience_orb 5.5 64.3 8.5 {Value:3,Motion:[2d,0d,0d]}")
            );
            tick_orbs(game, 1);
            assert_eq!(game.orbs[0].fire_ticks, fire, "{near} then {far}");
            let snow = if near == "powder_snow" { 6 } else { 7 };
            let melted = game.world.block(snow, 64, 8) == horizon_world::registry::BlockStateId(0);
            assert_eq!(melted, melts, "{near} then {far}");
        });
    }
}

/// Water an orb crosses puts it out (`Entity.applyEffectsFromBlocks`), though it ends in dry air.
#[test]
#[ignore = "daily"]
fn water_an_orb_flies_through_puts_it_out() {
    game(|game| {
        assert!(game.run_command("setblock 6 64 8 water"));
        assert!(game.run_command(
            "summon experience_orb 5.5 64.3 8.5 {Value:3,NoGravity:1b,Fire:300s,Motion:[2d,0d,0d]}"
        ));
        tick_orbs(game, 1);
        assert_eq!(game.orbs[0].fire_ticks, 0);
        assert!(game.orbs[0].position.x > 7.25, "the orb left the water");
    });
}

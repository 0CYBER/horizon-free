//! A projectile that strikes an item frame hurts it (#11383): `ItemFrame.hurtServer`
//! gives the item up, an empty frame breaks, and a fixed one refuses the hit.
use crate::game::Game;
use horizon_client::chunk::Chunk;
use horizon_core::position::ChunkPos;
use std::sync::Arc;

fn game<'a>(resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>) -> Game<'a> {
    let root = std::path::PathBuf::from(
        std::env::var_os("HORIZON_TEST_RESOURCES")
            .expect("set HORIZON_TEST_RESOURCES to prepared resources"),
    );
    let mut game = crate::game::game_tests::tests::loaded_game(
        resources,
        root.clone(),
        crate::game::execution_role::ExecutionRole::IntegratedServer,
    );
    game.build_registries();
    game.set_allow_commands(true);
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    game.block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
    for command in [
        "forceload add 0 0",
        "fill 0 63 0 15 63 15 stone",
        "fill 4 64 0 4 66 15 stone",
    ] {
        assert!(game.run_command(command), "{command}");
    }
    game
}

/// An arrow from `(0.5, 64.5, z)` flying east into the wall at x = 4.
fn shoot(game: &mut Game<'_>, z: f64) {
    assert!(game.run_command(&format!(
        "summon minecraft:arrow 0.5 64.5 {z} {{Motion:[1.0d,0.0d,0.0d]}}"
    )));
    for _ in 0..10 {
        game.tick_projectiles().unwrap();
    }
}

fn dropped(game: &Game<'_>, item: &str) -> usize {
    game.dropped
        .iter()
        .filter(|d| &*d.stack.item == item)
        .count()
}

#[test]
#[ignore = "daily"]
fn an_arrow_knocks_the_item_out_then_breaks_the_frame() {
    let mut resources = None;
    let mut game = game(&mut resources);
    // On the wall's west face (Facing 4: west).
    assert!(game.run_command(
        "summon minecraft:item_frame 3.5 64.5 6.5 {Facing:4b,Item:{id:\"minecraft:diamond\",count:1}}"
    ));
    assert_eq!(game.item_frames.len(), 1);
    shoot(&mut game, 6.5);
    assert_eq!(game.item_frames.len(), 1, "the first hit leaves the frame");
    assert!(game.item_frames[0].item.is_none(), "the item came out");
    assert_eq!(dropped(&game, "minecraft:diamond"), 1);
    // The empty frame breaks and drops itself.
    shoot(&mut game, 6.5);
    assert!(game.item_frames.is_empty());
    assert_eq!(dropped(&game, "minecraft:item_frame"), 1);
}

#[test]
#[ignore = "daily"]
fn a_fixed_frame_refuses_the_arrow() {
    let mut resources = None;
    let mut game = game(&mut resources);
    assert!(game.run_command(
        "summon minecraft:item_frame 3.5 64.5 9.5 {Facing:4b,Fixed:1b,Item:{id:\"minecraft:diamond\",count:1}}"
    ));
    shoot(&mut game, 9.5);
    assert_eq!(game.item_frames.len(), 1);
    assert!(
        game.item_frames[0].item.is_some(),
        "a fixed frame keeps its item"
    );
    assert_eq!(dropped(&game, "minecraft:diamond"), 0);
    // The frame took the arrow's hit and refused it, so the arrow turned back
    // (`AbstractArrow.onHitEntity`'s deflection) instead of reaching the wall.
    assert!(
        game.creatures
            .projectiles
            .iter()
            .all(|p| p.position.x < 3.9),
        "the arrow went through the frame"
    );
}

/// `BlockAttachedEntity.hurtServer`: `isInvulnerableToBase` refuses an
/// arrow's hit of a saved-`Invulnerable` frame: its item stays in it. A
/// plain frame beside it gives its item up to the same shot.
#[test]
#[ignore = "daily"]
fn an_invulnerable_frame_refuses_an_arrow() {
    let mut resources = None;
    let mut game = game(&mut resources);
    assert!(game.run_command(
        "summon minecraft:item_frame 3.5 64.5 6.5 {Facing:4b,Invulnerable:1b,Item:{id:\"minecraft:diamond\",count:1}}"
    ));
    assert!(game.run_command(
        "summon minecraft:item_frame 3.5 64.5 12.5 {Facing:4b,Item:{id:\"minecraft:diamond\",count:1}}"
    ));
    assert_eq!(game.item_frames.len(), 2);
    shoot(&mut game, 6.5);
    let kept = game
        .item_frames
        .iter()
        .find(|f| f.pos == [3, 64, 6])
        .expect("the invulnerable frame stays");
    assert!(kept.item.is_some(), "its item stays in it");
    assert_eq!(dropped(&game, "minecraft:diamond"), 0, "and nothing drops");
    shoot(&mut game, 12.5);
    let plain = game
        .item_frames
        .iter()
        .find(|f| f.pos == [3, 64, 12])
        .expect("the plain frame stays");
    assert!(plain.item.is_none(), "the plain frame gives its item up");
    assert_eq!(dropped(&game, "minecraft:diamond"), 1);
}

/// `BlockAttachedEntity.hurtServer` without `mobGriefing`: a mob's shot
/// takes a filled frame's item out but does not break the frame itself;
/// with the rule on it breaks whole.
#[test]
#[ignore = "daily"]
fn a_mob_shot_without_mob_griefing_takes_the_item_but_not_the_frame() {
    use crate::game::commands::Target;
    let mut resources = None;
    let mut game = game(&mut resources);
    assert!(game.run_command(
        "summon minecraft:item_frame 3.5 64.5 6.5 {Facing:4b,Item:{id:\"minecraft:diamond\",count:1}}"
    ));
    assert!(game.run_command("summon minecraft:item_frame 3.5 64.5 9.5 {Facing:4b}"));
    assert_eq!(game.item_frames.len(), 2);
    let filled = game.item_frames[0].id;
    let empty = game.item_frames[1].id;
    let mob = Some(Target::Mob(999));

    assert!(game.run_command("gamerule mob_griefing false"));
    assert!(
        !game.projectile_hurts_frame_from(empty, mob, false, "minecraft:arrow"),
        "the mob's hit does not break the empty frame"
    );
    assert_eq!(game.item_frames.len(), 2, "both frames stay");
    assert!(
        game.projectile_hurts_frame_from(filled, mob, false, "minecraft:arrow"),
        "but its item comes out"
    );
    assert_eq!(game.item_frames.len(), 2, "the filled frame stays");
    assert!(game.item_frames[0].item.is_none(), "emptied");
    assert_eq!(dropped(&game, "minecraft:diamond"), 1);

    // With `mobGriefing` on, the same hit breaks the now-empty frame whole.
    assert!(game.run_command("gamerule mob_griefing true"));
    assert!(game.projectile_hurts_frame_from(empty, mob, false, "minecraft:arrow"));
    assert_eq!(game.item_frames.len(), 1, "the empty frame broke");
    assert_eq!(dropped(&game, "minecraft:item_frame"), 1);
}

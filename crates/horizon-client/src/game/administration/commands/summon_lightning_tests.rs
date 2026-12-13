//! `/summon minecraft:lightning_bolt ... {NBT}`: `SummonCommand.createEntity`
//! loads every summon through `EntityType.loadEntityRecursive`, and a bolt is
//! no `Mob` for `finalize` to finish, so the NBT form spawns the same
//! transient bolt as the form without: it strikes, expires after its flashes,
//! and is never saved (`EntityTypes.LIGHTNING_BOLT` is `.noSave()`). A UUID
//! the level already holds refuses it with `commands.summon.failed.uuid`,
//! and the success reply reports its `CustomName` (`getDisplayName`).
use super::super::Game;
use horizon_client::chunk::Chunk;
use horizon_client::mobs::Species;
use horizon_core::position::ChunkPos;
use std::collections::HashSet;
use std::sync::Arc;

fn with_game(test: impl FnOnce(&mut Game<'_>)) {
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.build_registries();
        game.set_allow_commands(true);
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        // Normal: the strike starts fires and converts, outside peaceful.
        game.ui.difficulty = 2;
        test(game);
    });
}

/// Ticks bolts until none are left, within a bound no bolt's flashes outlast.
fn run_bolts_out(game: &mut Game<'_>) {
    for _ in 0..80 {
        if game.bolts.is_empty() {
            return;
        }
        game.tick_bolts();
    }
}

#[test]
#[ignore = "daily"]
fn a_lightning_bolt_summoned_with_nbt_strikes_expires_and_reports_its_custom_name() {
    with_game(|game| {
        assert!(game.run_command("summon minecraft:pig 8.5 64 8.5 {NoAI:1b}"));
        assert!(game
            .mobs
            .iter()
            .any(|m| m.species() == Species::Pig && !m.removed));
        assert!(game.run_command(
            r#"summon minecraft:lightning_bolt 8.5 64 8.5 {UUID:[I;171,0,0,7],CustomName:"Zap",Tags:["zap"]}"#
        ), "{:?}", game.ui.chat.recent_lines(3));
        let lines = game.ui.chat.recent_components(1);
        assert_eq!(lines[0]["translate"], "commands.summon.success");
        assert_eq!(lines[0]["with"][0]["text"], "Zap");
        // The transient bolt itself, at the asked position under its UUID:
        // no generic loaded entity stands in for it.
        assert_eq!(game.bolts.len(), 1);
        assert_eq!(game.bolts[0].at, [8.5, 64.0, 8.5]);
        assert_eq!(game.bolts[0].uuid, Some([171, 0, 0, 7]));
        assert!(game
            .others
            .iter()
            .all(|o| o.kind != "minecraft:lightning_bolt"));
        // `.noSave()`: the chunk save holds no bolt to reload.
        let chunks = game.entity_chunks(&HashSet::from([(0, 0)]), false);
        assert!(chunks
            .iter()
            .flat_map(|(_, tags)| tags)
            .all(|t| horizon_client::entity_nbt::kind(t).as_deref()
                != Some("minecraft:lightning_bolt")));
        // It strikes: the pig under it becomes a zombified piglin.
        game.tick_bolts();
        assert!(game
            .mobs
            .iter()
            .all(|m| m.species() != Species::Pig || m.removed));
        assert!(game
            .mobs
            .iter()
            .any(|m| m.species() == Species::ZombifiedPiglin && !m.removed));
        // And it expires: after its flashes the bolt is gone for good.
        run_bolts_out(game);
        assert!(game.bolts.is_empty());
    });
}

#[test]
#[ignore = "daily"]
fn a_lightning_bolt_summoned_with_a_taken_uuid_is_refused() {
    with_game(|game| {
        assert!(game
            .run_command("summon minecraft:pig 8.5 64 8.5 {UUID:[I;171,0,0,9],NoAI:1b}"));
        let next = game.next_entity;
        assert!(!game.run_command(
            "summon minecraft:lightning_bolt 8.5 64 8.5 {UUID:[I;171,0,0,9]}"
        ));
        assert!(serde_json::to_string(&game.ui.chat.recent_components(1))
            .unwrap()
            .contains("commands.summon.failed.uuid"));
        assert!(game.bolts.is_empty());
        assert!(game
            .others
            .iter()
            .all(|o| o.kind != "minecraft:lightning_bolt"));
        assert_eq!(game.next_entity, next);

        // A live bolt holds its UUID the other way too: a pig summoned with
        // it is refused while the bolt flashes, admitted once it expires.
        assert!(game.run_command(
            "summon minecraft:lightning_bolt 8.5 64 8.5 {UUID:[I;171,0,0,10]}"
        ));
        assert!(!game.run_command(
            "summon minecraft:pig 2.5 64 2.5 {UUID:[I;171,0,0,10],NoAI:1b}"
        ));
        run_bolts_out(game);
        assert!(game.bolts.is_empty());
        assert!(game.run_command(
            "summon minecraft:pig 2.5 64 2.5 {UUID:[I;171,0,0,10],NoAI:1b}"
        ));
    });
}

use crate::game::Game;
use horizon_client::chunk::Chunk;
use horizon_core::position::ChunkPos;
use mod_api::SoundSource;
use std::sync::Arc;

const NEUTRAL: usize = SoundSource::Neutral as usize;
const HOSTILE: usize = SoundSource::Hostile as usize;

fn puts_on(game: &mut Game<'_>, slot: &str, item: &str) -> Vec<(String, usize, [f64; 3])> {
    game.audio.capture = Some(Vec::new());
    assert!(game.run_command(&format!(
        "item replace entity @e[tag=worn] {slot} with {item}"
    )));
    let sounds = game.audio.capture.take().unwrap();
    sounds
        .into_iter()
        .map(|s| (s.event, s.source, s.position))
        .collect()
}

/// `SlotAccess.set` is `LivingEntity.setItemSlot`: `onEquipItem` plays the item's sound (a
/// saddled mob's own for a plain saddle) at the wearer's feet on its `getSoundSource()`.
/// Nothing before its first tick, for the item it wears already, or from a silent one.
#[test]
#[ignore = "daily"]
fn a_command_puts_on_equipment_with_its_sound() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    crate::game::resource_load::integrated_test_game!(
        game,
        root,
        std::env::temp_dir().join(format!("horizon-equip-sound-{}", std::process::id()))
    );
    game.build_registries();
    game.set_allow_commands(true);
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    game.block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
    assert!(game.run_command("difficulty normal"));
    assert!(game.run_command("forceload add 0 0"));
    for (kind, slot, item, sound, source) in [
        (
            "pig",
            "saddle",
            "saddle",
            "minecraft:entity.pig.saddle",
            NEUTRAL,
        ),
        (
            "zombie",
            "armor.head",
            "iron_helmet",
            "minecraft:item.armor.equip_iron",
            HOSTILE,
        ),
        (
            "armor_stand",
            "armor.head",
            "iron_helmet",
            "minecraft:item.armor.equip_iron",
            NEUTRAL,
        ),
    ] {
        for silent in [false, true] {
            game.mobs.clear();
            game.armor_stands.clear();
            assert!(game.run_command(&format!(
                "summon {kind} 2.5 64 2.5 {{NoAI:1b,Tags:[worn],Silent:{}b}}",
                i32::from(silent)
            )));
            let case = format!("{kind}, silent: {silent}");
            assert_eq!(puts_on(&mut game, slot, item), [], "first tick: {case}");
            assert_eq!(puts_on(&mut game, slot, "air"), [], "first tick: {case}");
            for mob in game.mobs.iter_mut() {
                mob.first_tick = false;
            }
            for stand in game.armor_stands.iter_mut() {
                stand.first_tick = false;
            }
            let expected = [(sound.to_owned(), source, [2.5, 64.0, 2.5])];
            let expected = &expected[usize::from(silent)..];
            assert_eq!(puts_on(&mut game, slot, item), expected, "{case}");
            assert_eq!(puts_on(&mut game, slot, item), [], "worn already: {case}");
            assert_eq!(puts_on(&mut game, slot, "air"), [], "taken off: {case}");
        }
    }
}

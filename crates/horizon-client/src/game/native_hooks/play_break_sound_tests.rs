#![cfg(test)]
use crate::game::{execution_role::ExecutionRole, native_entity_refs::tests::with_game};
use horizon_client::chunk::Chunk;
use horizon_core::position::BlockPos;
use horizon_world::level::LevelEvent;
use mod_api::{
    BlockPart, ClientHost, Flow, Hooks, ModEntry, PlayBreakSoundEvent, Registrar, SoundPlay,
    SoundSource,
};
use std::sync::{Arc, Mutex};

type Breaks = Arc<Mutex<Vec<BlockPos>>>;

struct Quiet {
    breaks: Breaks,
    replacement: Option<&'static str>,
}

#[mod_api::horizon_part]
impl BlockPart for Quiet {
    fn play_break_sound(&self, host: &mut dyn ClientHost, event: &mut PlayBreakSoundEvent) -> Flow {
        self.breaks.lock().unwrap().push(event.pos);
        if let Some(sound) = self.replacement {
            let at = [
                f64::from(event.pos.x) + 0.5,
                f64::from(event.pos.y) + 0.5,
                f64::from(event.pos.z) + 0.5,
            ];
            assert!(
                host.play_local_sound(&SoundPlay::at(sound, SoundSource::Blocks, at), 0)
                    .is_some()
            );
        }
        Flow::Cancel
    }
}

struct Register {
    breaks: Breaks,
    replacement: Option<&'static str>,
}

#[mod_api::__subscriptions]
impl Hooks for Register {
    fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
        let block = r.block_key("minecraft:glass");
        r.block_part(
            block,
            Quiet {
                breaks: self.breaks.clone(),
                replacement: self.replacement,
            },
        );
    }
}

#[test]
#[ignore = "daily"]
fn a_cancelling_part_silences_level_event_2001_and_keeps_the_debris() {
    let breaks = Breaks::default();
    let mods = vec![ModEntry::new(
        "quiet_break",
        Box::new(Register {
            breaks: breaks.clone(),
            replacement: None,
        }),
    )];
    mod_platform::testing::with_mods(mods.into(), || {
        with_game(|game| {
            game.options.execution_role = ExecutionRole::Client;
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            let glass = game
                .pack
                .assets
                .registry
                .default_state("minecraft:glass")
                .unwrap();
            let air = game
                .pack
                .assets
                .registry
                .default_state("minecraft:air")
                .unwrap();

            // Stone: vanilla break sound plays, debris spawns, glass part is not asked.
            game.particles.clear();
            game.audio.capture = Some(Vec::new());
            breaks.lock().unwrap().clear();
            game.level_events.push(LevelEvent::LevelEvent {
                id: 2001,
                pos: BlockPos::new(5, 63, 4),
                data: stone.0 as i32,
                source: None,
            });
            game.process_level_events().unwrap();
            let captured = game.audio.capture.as_ref().unwrap();
            assert_eq!(captured.len(), 1);
            assert_eq!(captured[0].event, "minecraft:block.stone.break");
            assert_eq!(captured[0].position, [5.5, 63.5, 4.5]);
            assert_eq!((captured[0].volume, captured[0].pitch), (1.0, 0.8));
            assert!(breaks.lock().unwrap().is_empty());
            assert!(game.particles.group_count() > 0);

            // Glass: cancelled by part -> silent, part asked once at pos, debris still spawns.
            game.particles.clear();
            game.audio.capture = Some(Vec::new());
            breaks.lock().unwrap().clear();
            game.level_events.push(LevelEvent::LevelEvent {
                id: 2001,
                pos: BlockPos::new(6, 63, 4),
                data: glass.0 as i32,
                source: None,
            });
            game.process_level_events().unwrap();
            assert!(game.audio.capture.as_ref().unwrap().is_empty());
            assert_eq!(*breaks.lock().unwrap(), [BlockPos::new(6, 63, 4)]);
            assert!(game.particles.group_count() > 0);

            // Air: never asks any part and plays nothing.
            game.audio.capture = Some(Vec::new());
            breaks.lock().unwrap().clear();
            game.level_events.push(LevelEvent::LevelEvent {
                id: 2001,
                pos: BlockPos::new(7, 63, 4),
                data: air.0 as i32,
                source: None,
            });
            game.process_level_events().unwrap();
            assert!(game.audio.capture.as_ref().unwrap().is_empty());
            assert!(breaks.lock().unwrap().is_empty());
        });
    });
}

#[test]
#[ignore = "daily"]
fn predicted_break_cancels_and_plays_replacement_sound() {
    let breaks = Breaks::default();
    let mods = vec![ModEntry::new(
        "replace_break",
        Box::new(Register {
            breaks: breaks.clone(),
            replacement: Some("minecraft:block.amethyst_block.break"),
        }),
    )];
    mod_platform::testing::with_mods(mods.into(), || {
        with_game(|game| {
            game.options.execution_role = ExecutionRole::Client;
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            let glass = game
                .pack
                .assets
                .registry
                .default_state("minecraft:glass")
                .unwrap();

            // Glass predicted break: vanilla break sound is suppressed, replacement sound plays,
            // and destroy particles still spawn.
            game.world.set(5, 63, 4, glass).unwrap();
            game.particles.clear();
            game.audio.capture = Some(Vec::new());
            game.audio.heard.clear();
            breaks.lock().unwrap().clear();
            game.predict_break([5, 63, 4], glass, 1);
            assert!(game.audio.capture.as_ref().unwrap().is_empty());
            assert_eq!(*breaks.lock().unwrap(), [BlockPos::new(5, 63, 4)]);
            assert_eq!(game.mod_sounds.queued.borrow().len(), 1);
            assert!(game.particles.group_count() > 0);
            game.tick_sound_engine();
            assert_eq!(
                game.audio.heard.get("minecraft:block.amethyst_block.break"),
                Some(&1)
            );

            // Stone predicted break: unsubscribed block still plays vanilla stone break sound.
            game.world.set(6, 63, 4, stone).unwrap();
            game.audio.capture = Some(Vec::new());
            breaks.lock().unwrap().clear();
            game.predict_break([6, 63, 4], stone, 2);
            let captured = game.audio.capture.as_ref().unwrap();
            assert_eq!(captured.len(), 1);
            assert_eq!(captured[0].event, "minecraft:block.stone.break");
            assert!(breaks.lock().unwrap().is_empty());
        });
    });
}

#[test]
#[ignore = "daily"]
fn the_server_thread_never_asks_a_part() {
    let breaks = Breaks::default();
    let mods = vec![ModEntry::new(
        "quiet_break",
        Box::new(Register {
            breaks: breaks.clone(),
            replacement: None,
        }),
    )];
    mod_platform::testing::with_mods(mods.into(), || {
        with_game(|game| {
            game.options.execution_role = ExecutionRole::IntegratedServer;
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let glass = game
                .pack
                .assets
                .registry
                .default_state("minecraft:glass")
                .unwrap();
            breaks.lock().unwrap().clear();
            game.level_events.push(LevelEvent::LevelEvent {
                id: 2001,
                pos: BlockPos::new(5, 63, 4),
                data: glass.0 as i32,
                source: None,
            });
            game.process_level_events().unwrap();
            assert!(breaks.lock().unwrap().is_empty());
        });
    });
}

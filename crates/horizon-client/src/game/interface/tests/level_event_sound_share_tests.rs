//! `ServerLevel.levelEvent` only sends `ClientboundLevelEventPacket`: each client
//! plays the event's sound from `LevelEventHandler.levelEvent`. A hosting `Game`
//! runs that handler too, so what it plays must not also reach the guests as a
//! sound packet (#20866).
use crate::game::*;
use horizon_client::chunk::Chunk;

fn with_host(test: impl FnOnce(&mut Game<'_>)) {
    let mut resources = None;
    let mut g = crate::game::game_tests::tests::server_game(&mut resources);
    g.options.dedicated = Some(Vec::new());
    g.world = World::new(g.res.facts().air, 1);
    // Capturing is what a `Game` open to the network does.
    g.audio.capture = Some(Vec::new());
    test(&mut g);
}

fn event(id: i32, data: i32) -> LevelEvent {
    LevelEvent::LevelEvent {
        id,
        pos: BlockPos::new(0, 64, 0),
        data,
        source: None,
    }
}

/// Bone meal (1505), fire extinguished (1009), anvil landing (1031), chorus
/// flower (1033, 1034), grindstone (1042), lectern (1043), smithing table (1044),
/// dripstone into a cauldron (1046, 1047), torch burnout (1502), a dragon
/// fireball's burst (2006 with data 1), and the trial spawner's and vault's
/// events (3012 to 3016, 3018 to 3021) reach the guests as the level event
/// alone, while the level's own `playSound` is still shared.
#[test]
#[ignore = "daily"]
fn level_event_sounds_reach_guests_only_as_the_level_event() {
    with_host(|g| {
        let events = [
            (1505, 0),
            (1009, 0),
            (1031, 0),
            (1033, 0),
            (1034, 0),
            (1042, 0),
            (1043, 0),
            (1044, 0),
            (1046, 0),
            (1047, 0),
            (1502, 0),
            (2006, 1),
            (3012, 0),
            (3013, 0),
            (3014, 0),
            (3015, 0),
            (3016, 0),
            (3018, 0),
            (3019, 0),
            (3020, 0),
            (3021, 0),
        ];
        g.level_events
            .extend(events.iter().map(|&(id, data)| event(id, data)));
        g.process_level_events().unwrap();
        let heard: Vec<_> = g.audio.heard.keys().cloned().collect();
        assert!(
            heard.iter().any(|s| s.ends_with("item.bone_meal.use"))
                && heard.iter().any(|s| s.ends_with("block.grindstone.use")),
            "the host's handler still plays them: {heard:?}"
        );
        let captured: Vec<_> = g
            .audio
            .capture
            .as_ref()
            .unwrap()
            .iter()
            .map(|s| s.event.clone())
            .collect();
        assert!(
            captured.is_empty(),
            "no level event sound is sent as a sound packet too: {captured:?}"
        );
        let sent: Vec<_> = g.level_outbox.events.iter().map(|e| e.kind).collect();
        assert_eq!(
            sent,
            events.iter().map(|&(id, _)| id).collect::<Vec<_>>(),
            "each event reaches the guests"
        );

        // `Level.playSound(null, pos, ...)` is the server's sound: shared.
        g.level_events.push(LevelEvent::Sound {
            pos: BlockPos::new(0, 64, 0),
            sound: "minecraft:block.note_block.harp".into(),
            volume: 1.0,
            pitch: 1.0,
        });
        g.process_level_events().unwrap();
        let captured = g.audio.capture.as_ref().unwrap();
        assert_eq!(captured.len(), 1);
        assert_eq!(captured[0].event, "minecraft:block.note_block.harp");
    });
}

/// `TntBlock.prime(level, pos)`, as a redstone signal calls it: the sound plays at the
/// `PrimedTnt`'s feet, on BLOCKS.
#[test]
#[ignore = "daily"]
fn tnt_lit_by_redstone_sounds_at_its_feet_on_blocks() {
    with_host(|g| {
        g.world.chunks.insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let registry = &g.pack.assets.registry;
        let tnt = registry.default_state("minecraft:tnt").unwrap();
        let power = registry.default_state("minecraft:redstone_block").unwrap();
        g.level_set([2, 64, 2], tnt).unwrap();
        g.audio.capture = Some(Vec::new());
        g.level_set([3, 64, 2], power).unwrap();
        g.process_level_events().unwrap();
        let primed: Vec<_> = g
            .audio
            .capture
            .iter()
            .flatten()
            .filter(|s| s.event == "minecraft:entity.tnt.primed")
            .map(|s| (s.position, s.source))
            .collect();
        let blocks = mod_api::SoundSource::Blocks.index();
        assert_eq!(primed, [([2.5, 64.0, 2.5], blocks)]);
    });
}

use super::*;
use horizon_client::chunk::Chunk;
use horizon_core::{position::ChunkPos, random::LegacyRandom};
use horizon_world::level::LevelEvent;
use std::sync::Arc;

#[test]
#[ignore = "daily"]
fn level_event_shriek_keeps_local_play_and_random_but_not_shared_capture() {
    let root = std::path::PathBuf::from(
        std::env::var_os("HORIZON_TEST_RESOURCES").expect("prepared resources required"),
    );
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::loaded_game(
        &mut resources,
        root,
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
    assert!(game.run_command("forceload add 0 0"));
    assert!(game.run_command("setblock 4 200 4 sculk_shrieker[waterlogged=false] strict"));
    assert!(game.run_command("setblock 7 200 4 sculk_shrieker[waterlogged=true] strict"));
    assert_eq!(
        game.state_property(game.world.block(4, 200, 4), "waterlogged"),
        Some("false")
    );
    assert_eq!(
        game.state_property(game.world.block(7, 200, 4), "waterlogged"),
        Some("true")
    );
    game.particles.requested = Some(Vec::new());
    game.particles.seed_randoms(6500, 6501, 6502);
    let mut random = LegacyRandom::new(6500);
    let clock = game.world.game_time;
    let mut world_random = game.world.random.clone();
    let effect = "minecraft:block.sculk_shrieker.shriek";
    let before = "minecraft:block.note_block.pling";
    let after = "minecraft:block.amethyst_block.chime";
    game.audio.capture = Some(Vec::new());
    game.audio
        .play_on(4, before, Some([1.5, 200.0, 4.5]), 1.0, 1.0);
    game.level_events.push(LevelEvent::LevelEvent {
        source: None,
        id: 3007,
        pos: BlockPos::new(4, 200, 4),
        data: 0,
    });
    game.process_level_events().unwrap();
    assert_eq!(
        game.audio.heard.get(effect),
        Some(&1),
        "dry effect must still play locally"
    );
    random.next_float(); // Same single pitch draw after the particle requests.
    assert_eq!(
        game.particles.random().next_long(),
        random.next_long(),
        "dry random continuation"
    );
    game.level_events.push(LevelEvent::LevelEvent {
        source: None,
        id: 3007,
        pos: BlockPos::new(7, 200, 4),
        data: 0,
    });
    game.process_level_events().unwrap();
    assert_eq!(
        game.audio.heard.get(effect),
        Some(&1),
        "waterlogged effect stays silent"
    );
    assert_eq!(
        game.particles.random().next_long(),
        random.next_long(),
        "wet branch consumes no pitch draw"
    );
    let requests = game.particles.requested.as_ref().unwrap();
    assert_eq!(requests.len(), 20);
    for (i, (options, position, velocity)) in requests.iter().enumerate() {
        assert_eq!(options.ty, ParticleType::Shriek);
        assert_eq!(options.scale, ((i % 10) * 5) as f32);
        assert_eq!(*position, [if i < 10 { 4.5 } else { 7.5 }, 200.5, 4.5]);
        assert_eq!(*velocity, [0.0; 3]);
    }
    game.audio
        .play_on(4, after, Some([2.5, 200.0, 4.5]), 0.5, 1.25);
    assert_eq!(game.audio.heard.get(before), Some(&1));
    assert_eq!(game.audio.heard.get(after), Some(&1));
    assert_eq!(game.world.game_time, clock);
    assert_eq!(
        game.world.random.next_long(),
        world_random.next_long(),
        "level random continuation"
    );
    let shared = game
        .audio
        .capture
        .as_ref()
        .expect("shared capture restored");
    assert_eq!(
        shared.iter().map(|s| s.event.as_str()).collect::<Vec<_>>(),
        vec![before, after],
        "client-level shriek entered shared capture"
    );
    for (sound, (position, volume, pitch)) in shared.iter().zip([
        ([1.5, 200.0, 4.5], 1.0, 1.0),
        ([2.5, 200.0, 4.5], 0.5, 1.25),
    ]) {
        assert_eq!(
            (sound.position, sound.volume, sound.pitch, sound.source),
            (position, volume, pitch, 4)
        );
        assert_eq!((sound.entity, sound.except_entity), (None, None));
    }
}

/// `SculkShriekerBlock.stepOn` → `tryGetPlayer`: a ridden mob sets a
/// shrieker off only while its rider steers it (`getControllingPassenger`):
/// not an unsaddled horse or a saddled pig whose rider holds no carrot on a
/// stick, but the pig once they hold one.
#[test]
#[ignore = "daily"]
fn a_ridden_mob_shrieks_only_for_a_rider_that_steers_it() {
    use crate::game::native_entity_refs::tests::with_game;
    use horizon_client::mobs::equine::Rider;

    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.sculk_prepare();
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let shrieker = game
            .pack
            .assets
            .registry
            .default_state("minecraft:sculk_shrieker")
            .unwrap();
        game.world.set(1, 64, 1, shrieker).unwrap();
        game.sculk_sync_index();
        let at = Vec3::new(1.5, 65.0, 1.5);
        let ridden = |game: &mut Game<'_>, id: u32, kind: &str, saddled: bool| {
            let kind = game.res.mob_types().get(kind).unwrap().clone();
            let mut mob = Mob::new(id, kind, at, 0.0);
            mob.extra.set_saddled(saddled);
            mob.rider = Some(Rider::default());
            game.mobs.push(mob);
        };
        let shrieking = |game: &Game<'_>| game.shrieker_shrieking(game.world.block(1, 64, 1));

        ridden(game, 1, "minecraft:horse", false);
        game.sculk_stand_on(&[Standing::of(EventSource::Mob(1), at)]);
        assert!(!shrieking(game), "nobody steers an unsaddled horse");

        ridden(game, 2, "minecraft:pig", true);
        game.sculk_stand_on(&[Standing::of(EventSource::Mob(2), at)]);
        assert!(
            !shrieking(game),
            "a pig's rider steers only with a carrot on a stick"
        );

        game.mobs[1].rider.as_mut().unwrap().steer = true;
        game.sculk_stand_on(&[Standing::of(EventSource::Mob(2), at)]);
        assert!(shrieking(game), "the pig's rider steers it");
    });
}

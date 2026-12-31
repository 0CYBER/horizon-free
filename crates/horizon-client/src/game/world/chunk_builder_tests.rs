use super::{
    control::ControlCamera,
    native_entity_refs::tests::{run_fresh_cases, with_client_game},
    native_hooks::particle_count_tests::frame_scene,
};
use horizon_client::{chunk::Chunk, options_ui::Opt};
use horizon_core::geometry::Vec3;

#[test]
#[ignore = "daily"]
fn nearby_chunk_updates_follow_the_rendered_camera() {
    let name = "game::chunk_builder_tests::nearby_chunk_updates_follow_the_rendered_camera";
    if run_fresh_cases(name, "HORIZON_CHUNK_BUILDER_CHILD", &["camera"]) {
        return;
    }
    with_client_game(|game| {
        let _event_loop = frame_scene(game);
        game.streaming.paused = false;
        game.streaming.remote = true;
        game.streaming.mesh = true;
        game.streaming.radius = 6;
        // The player stays at x=0.5. Watch a section outside the player's
        // immediate radius, with the server's light in all nine columns.
        game.control_camera = Some(ControlCamera {
            position: Vec3::new(56.5, 72.5, 4.5),
            yaw: 0.0,
            pitch: 0.0,
            roll: None,
            fov: None,
        });
        for z in -1..=1 {
            for x in 2..=4 {
                let mut chunk = Chunk::empty(x, z);
                chunk.lit = true;
                game.streaming.insert_remote(&mut game.world, chunk);
            }
        }
        let section = game.section_of([56, 72, 8]).unwrap();
        let (empty, _) = game.streaming.update(&mut game.world);
        assert!(empty.iter().any(|(key, _)| *key == section));
        game.streaming.free(empty);
        game.render_with(|_, _| Ok(true)).unwrap();
        // Threaded -> Semi Blocking -> Fully Blocking, through the video setting.
        for _ in 0..2 {
            Opt::ChunkBuilder.cycle(&mut game.settings, false, [320, 240]);
        }
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        // This checks camera selection, not whether preparation fits in 2 ms.
        game.streaming
            .set_nearby_mesh_budget_for_test(std::time::Duration::MAX);
        game.world.set(56, 72, 8, stone).unwrap();
        game.update_world();
        // The server change must reach the renderer without another streaming
        // update to accept a worker's result.
        game.render_with(|renderer, _| {
            assert!(renderer.has_section(section));
            Ok(true)
        })
        .unwrap();
    });
}

//! A Horizon pack whose `[[materials]] blocks` name a tag, built while the world's tags change:
//! `Game::invalidate_tagged_shader_ids` builds it again, and the build that installs is the one
//! with the new tags, on a real offscreen renderer.
use crate::game::native_entity_refs::tests::{run_fresh_cases, with_client_game};
use crate::game::native_hooks::particle_count_tests::frame_scene;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

const MANIFEST: &str = "schema = 1\nid = \"retag\"\nname = \"Retag\"\nversion = \"1\"\n\
                        api = \"0.2\"\n[material]\nfile = \"material.wgsl\"\n\
                        [[materials]]\nid = 7\nblocks = [\"#logs\"]\ntranslucent = true\n";
const MATERIAL: &str =
    "fn material(input: MaterialInput) -> Surface { return Surface(input.albedo); }\n";

/// The world's tags as they are, but `minecraft:logs` only `log`.
fn logs_are(game: &mut super::Game<'_>, log: &str) {
    let mut items = world_items!(game).clone();
    let tags: &mut HashMap<String, HashSet<String>> = &mut items.block_tags;
    tags.insert("minecraft:logs".into(), HashSet::from([log.to_owned()]));
    game.server_items = Some(Arc::new(items));
}

/// Whether the installed pack draws `sprite` (`minecraft:block/oak_log`) in the translucent
/// pass: its `#logs` material says so.
fn translucent(game: &super::Game<'_>, sprite: &str) -> bool {
    let layer = game.pack.render.sprite_layers[sprite] as usize;
    game.streaming.translucent_layers.get(layer) == Some(&true)
}

/// The tags change while the pack's first build, with the old tags, is still in flight: it is
/// built again with the new ones, and that build replaces the first, which never installs.
#[test]
#[ignore = "daily"]
fn new_tags_rebuild_a_pack_still_building_with_them() {
    // frame_scene builds a winit event loop, which a process builds only once.
    let name = "game::shader_pack_retag_tests::new_tags_rebuild_a_pack_still_building_with_them";
    if run_fresh_cases(name, "HORIZON_SHADER_PACK_RETAG_CHILD", &["retag"]) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let pack = dir.path().join("retag");
    std::fs::create_dir(&pack).unwrap();
    std::fs::write(pack.join(horizon_shader_api::MANIFEST), MANIFEST).unwrap();
    std::fs::write(pack.join("material.wgsl"), MATERIAL).unwrap();
    with_client_game(|game| {
        let _event_loop = frame_scene(game);
        logs_are(game, "minecraft:oak_log");
        let path = game
            .native_shaders
            .resolve_path(|| dir.path().to_path_buf(), "retag", true);
        assert_eq!(path, pack);
        assert!(!game.tick_native_shader_pack(&path));
        let loading = |game: &super::Game<'_>| {
            game.renderer
                .as_ref()
                .is_some_and(|r| r.native_pack_loading())
        };
        // Loading until the game polls it, finished or not.
        assert!(loading(game), "the first build is in flight");
        logs_are(game, "minecraft:birch_log");
        game.invalidate_tagged_shader_ids();
        let mut stale = game.tick_native_shader_pack(&path);
        for _ in 0..2 {
            stale |= game.wait_native_shader_pack();
            if !stale {
                break;
            }
            stale = game.tick_native_shader_pack(&path);
        }
        assert!(!stale && !loading(game), "the second build installed");
        assert!(
            translucent(game, "minecraft:block/birch_log"),
            "the new tag's log"
        );
        assert!(
            !translucent(game, "minecraft:block/oak_log"),
            "the old tag's log"
        );
    });
}

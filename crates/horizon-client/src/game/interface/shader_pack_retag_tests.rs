//! Packs that name a block tag, while the world's tags change and
//! `Game::invalidate_tagged_shader_ids` builds them again, on a real offscreen renderer: a
//! Horizon pack's `[[materials]] blocks`, and a `shaders/` pack's `layer.*` lines.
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

/// Whether the last `shader_pack_inputs` queued sections to mesh again; the queue is emptied.
fn remeshed(game: &mut super::Game<'_>) -> bool {
    let queued = game.world.dirty_sections.columns().next().is_some();
    let columns: Vec<_> = game
        .world
        .dirty_sections
        .columns()
        .map(|(c, _)| c)
        .collect();
    for (x, z) in columns {
        game.world.dirty_sections.take_column(x, z);
    }
    queued
}

/// The world's tags as they are, but `demo:layered` only `member`.
fn layered_is(game: &mut super::Game<'_>, member: &str) {
    let mut items = world_items!(game).clone();
    let tags: &mut HashMap<String, HashSet<String>> = &mut items.block_tags;
    tags.insert("demo:layered".into(), HashSet::from([member.to_owned()]));
    // A tag the pack does not name changes with every `UpdateTags`.
    tags.insert("demo:unrelated".into(), HashSet::from([member.to_owned()]));
    game.server_items = Some(Arc::new(items));
}

/// The table the pack should have when `block` alone is translucent, as its lines name it.
fn translucent_only(
    game: &super::Game<'_>,
    block: &str,
) -> horizon_client::mesher::BlockLayerTable {
    let text = format!("layer.translucent={block}\n");
    let properties =
        horizon_shaders::Properties::parse(&text, &horizon_shaders::Macros::standard());
    horizon_client::mesher::BlockLayerTable::resolve(
        &game.pack.assets.registry,
        &horizon_shaders::BlockLayers::parse(&properties),
    )
}

/// The table the running pack routes with, without the lava sprites the loader adds.
fn routed(game: &super::Game<'_>) -> horizon_client::mesher::BlockLayerTable {
    (*game.streaming.block_layers)
        .clone()
        .with_lava_layers(Vec::new())
}

/// A `shaders/` pack whose only tag is in a `layer.*` line, over a chunk holding the blocks it
/// moves: new members replace its routing with one remesh, the same tags, or others it does
/// not name, cause none, and turning it off restores the default.
#[test]
#[ignore = "daily"]
fn new_tags_reroute_a_shaders_pack_s_layers() {
    let name = "game::shader_pack_retag_tests::new_tags_reroute_a_shaders_pack_s_layers";
    if run_fresh_cases(name, "HORIZON_SHADER_PACK_LAYERS_CHILD", &["layers"]) {
        return;
    }
    with_client_game(|game| {
        let _event_loop = frame_scene(game);
        let shaders = super::Game::shader_packs_dir().join("layers/shaders");
        std::fs::create_dir_all(&shaders).unwrap();
        let properties = "layer.translucent=%demo:layered\n";
        let file = shaders.join("block.properties");
        std::fs::write(&file, properties).unwrap();
        // A lit column holding a state of each block, which a remesh queues again.
        let registry = &game.pack.assets.registry;
        let mut chunk = horizon_client::chunk::Chunk::empty(0, 0);
        for (x, block) in ["minecraft:iron_bars", "minecraft:poppy"]
            .into_iter()
            .enumerate()
        {
            chunk.set(x as i32, 64, 0, registry.default_state(block).unwrap().0);
        }
        chunk.lit = true;
        game.streaming.insert_remote(&mut game.world, chunk);
        let off = game.streaming.block_layers.clone();
        let frame = |game: &mut super::Game<'_>| {
            game.shader_pack_inputs(glam::DVec3::ZERO, 0.0, &Default::default());
        };
        let bars = translucent_only(game, "minecraft:iron_bars");
        let poppy = translucent_only(game, "minecraft:poppy");
        assert!(bars != poppy && bars != *off && poppy != *off);

        layered_is(game, "minecraft:iron_bars");
        game.settings.horizon.shader_pack = "layers".into();
        remeshed(game);
        frame(game);
        assert!(game.streaming.shader_pack, "the pack is loaded");
        assert!(routed(game) == bars, "the pack routes the iron bars");
        assert!(remeshed(game), "and sections mesh with it");

        // Rewritten under the running pack, which the same tags must not load again.
        std::fs::write(&file, "layer.solid=%demo:layered\n").unwrap();
        game.invalidate_tagged_shader_ids();
        frame(game);
        assert!(routed(game) == bars, "the same tags keep the pack");
        assert!(!remeshed(game), "and queue nothing");
        // Neither does a tag the pack does not name.
        let mut items = world_items!(game).clone();
        items.block_tags.insert(
            "demo:unrelated".into(),
            HashSet::from(["minecraft:stone".to_owned()]),
        );
        game.server_items = Some(Arc::new(items));
        game.invalidate_tagged_shader_ids();
        frame(game);
        assert!(
            routed(game) == bars && !remeshed(game),
            "an unrelated tag keeps it too"
        );
        std::fs::write(&file, properties).unwrap();

        layered_is(game, "minecraft:poppy");
        game.invalidate_tagged_shader_ids();
        frame(game);
        assert!(game.streaming.shader_pack, "the pack is loaded again");
        assert!(
            routed(game) == poppy,
            "the new member moves, the old one is released"
        );
        assert!(remeshed(game), "the new tags queue the sections");
        frame(game);
        assert!(!remeshed(game), "once");

        // A second change during the cooldown stays pending and applies the latest tag later.
        layered_is(game, "minecraft:iron_bars");
        game.invalidate_tagged_shader_ids();
        frame(game);
        assert!(
            routed(game) == poppy && !remeshed(game),
            "retag is deferred"
        );
        // Simulate the cooldown expiring without a wall-clock sleep or waiting for the driver.
        game.native_shaders.classic_retagged_at = None;
        frame(game);
        assert!(routed(game) == bars && remeshed(game), "latest tags apply");

        game.settings.horizon.shader_pack.clear();
        frame(game);
        assert!(!game.streaming.shader_pack && game.streaming.block_layers == off);
        assert!(remeshed(game), "the pack's routing is gone");
    });
}

/// A temporary failure to start the build must not publish pack meshing or blacklist the pack.
#[test]
#[ignore = "daily"]
fn classic_pack_thread_failure_clears_meshing_and_allows_retry() {
    let name = "game::shader_pack_retag_tests::classic_pack_thread_failure_clears_meshing_and_allows_retry";
    if run_fresh_cases(name, "HORIZON_SHADER_PACK_THREAD_CHILD", &["thread"]) {
        return;
    }
    with_client_game(|game| {
        let _event_loop = frame_scene(game);
        let shaders = super::Game::shader_packs_dir().join("thread/shaders");
        std::fs::create_dir_all(&shaders).unwrap();
        std::fs::write(
            shaders.join("block.properties"),
            "layer.solid=minecraft:poppy\n",
        )
        .unwrap();
        let off = game.streaming.block_layers.clone();
        game.settings.horizon.shader_pack = "thread".into();
        horizon_client::gfx::fail_next_classic_pack_thread();
        game.shader_pack_inputs(glam::DVec3::ZERO, 0.0, &Default::default());
        assert!(game.pack_ids.is_none());
        assert!(!game.streaming.shader_pack);
        assert!(!game.streaming.shader_pack_lighting);
        assert!(!game.streaming.separate_ao);
        assert_eq!(game.streaming.block_layers, off);
        assert!(game.settings.horizon.shader_pack.is_empty());

        // The next frame sees the pack off; picking it again then builds it.
        game.shader_pack_inputs(glam::DVec3::ZERO, 0.0, &Default::default());
        game.settings.horizon.shader_pack = "thread".into();
        game.shader_pack_inputs(glam::DVec3::ZERO, 0.0, &Default::default());
        assert!(game.pack_ids.is_some(), "the same pack may be picked again");
        assert!(game.streaming.shader_pack);
    });
}

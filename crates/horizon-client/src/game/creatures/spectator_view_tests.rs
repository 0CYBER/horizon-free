//! `Entity.isInvisibleTo`: a spectator sees an invisible body as the translucent
//! one (`LivingEntityRenderer.submit`'s `forceTransparent`), anyone else not at all.
use crate::game::{Audio, Game, Options, Progress, Settings, execution_role, load_resources};
use horizon_client::chunk::Chunk;
use horizon_client::command::args::GameMode;
use horizon_client::mobs::{Mob, MobTypes};
use horizon_core::geometry::Vec3;
use horizon_core::position::ChunkPos;
use std::sync::Arc;

/// The prepared vanilla resources.
fn root() -> std::path::PathBuf {
    std::env::var_os("HORIZON_TEST_RESOURCES")
        .map(std::path::PathBuf::from)
        .expect("set HORIZON_TEST_RESOURCES to prepared resources")
}

fn game<'a>(resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>) -> Game<'a> {
    let root = root();
    let mut game = crate::game::game_tests::tests::loaded_game(
        resources,
        root.clone(),
        crate::game::execution_role::ExecutionRole::IntegratedServer,
    );
    game.build_registries();
    // The atlas the game bakes at startup: `mob_geometry` finds a body's texture in it.
    game.gui.atlas = horizon_client::hud::HudAtlas::build(
        &horizon_assets::resource_source::ResourceSource::directory(root.clone()),
    )
    .unwrap();
    game.set_allow_commands(true);
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    game.block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
    for command in ["forceload add 0 0", "fill 0 63 0 15 63 15 stone"] {
        assert!(game.run_command(command), "{command}");
    }
    game
}

/// Like [`game`], but loads resources with `ExecutionRole::Client` so block models
/// (`model_catalog` and `layer_names`) are baked for `block_model_vertices` /
/// `sulfur_cube_body_geometry`; `UiResources::load` builds `gui.atlas`.
fn client_game<'a>(resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>) -> Game<'a> {
    let root = root();
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        crate::game::execution_role::ExecutionRole::Client,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = execution_role::ExecutionRole::IntegratedServer;
    let res = resources.insert(loaded.resources);
    let mut game = Game::new(
        res,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        )),
        None,
    )
    .unwrap();
    game.build_registries();
    game.set_allow_commands(true);
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    game.block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
    for command in ["forceload add 0 0", "fill 0 63 0 15 63 15 stone"] {
        assert!(game.run_command(command), "{command}");
    }
    game
}

/// `/effect give @e[type=minecraft:pig,limit=1] minecraft:invisibility 100 0`
/// sets the shared invisible flag a client reads (`LivingEntity.updateInvisibilityStatus`).
/// `Entity.isInvisibleTo` is false for a spectator, so `LivingEntityRenderer.submit`
/// draws the body it cannot show as visible as `entityTranslucentCull` at
/// `ARGB.multiply(654311423, getModelTint)`: alpha 38, in the blending pass, without
/// back faces, so a camera inside the body sees none of it.
#[test]
#[ignore = "daily"]
fn a_spectator_sees_the_invisible_body() {
    let mut resources = None;
    let mut game = game(&mut resources);
    let types = MobTypes::load(&root()).unwrap();
    let kind = Arc::new(types.types["minecraft:pig"].clone());
    let mut pig = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
    pig.invisible = true;
    game.mobs.push(pig);
    let camera = glam::DVec3::new(6.5, 65.0, 6.5);

    // Anyone but a spectator sees no body at all.
    let mut out = Vec::new();
    game.joined_geometry(camera, 0.0, None, &mut out, &mut Vec::new());
    assert!(out.is_empty(), "an invisible body is hidden from a player");

    // A spectator sees it forced translucent.
    game.set_mode(GameMode::Spectator);
    let mut out = Vec::new();
    game.joined_geometry(camera, 0.0, None, &mut out, &mut Vec::new());
    assert!(!out.is_empty(), "a spectator sees the invisible body");
    assert!(
        out.iter().all(|v| v.color >> 24 == 0x26),
        "the body is forced translucent (alpha 38)"
    );
    assert!(
        out.iter()
            .all(|v| v.layer & horizon_client::gfx::OIT_ENTITY != 0),
        "the translucent body blends"
    );
    assert!(
        out.iter()
            .all(|v| horizon_client::mesher::culls_back(v.normal)),
        "its back faces are culled"
    );
}

/// `SulfurCubeInnerLayer.submit` draws a contained block without checking
/// `state.isInvisible`, while the fallback inner core checks `!state.isInvisible`.
#[test]
#[ignore = "daily"]
fn an_invisible_sulfur_cube_keeps_its_contained_block() {
    let mut resources = None;
    let mut game = client_game(&mut resources);
    let types = MobTypes::load(&root()).unwrap();
    let kind = Arc::new(types.types["minecraft:sulfur_cube"].clone());
    let mut cube = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
    cube.invisible = true;
    cube.extra.set_body(Some("minecraft:tnt".into()));
    game.mobs.push(cube);
    let camera = glam::DVec3::new(6.5, 65.0, 6.5);

    // 1. Normal viewer + invisible cube with contained block: only the block draws.
    let mut out = Vec::new();
    game.joined_geometry(camera, 0.0, None, &mut out, &mut Vec::new());
    assert!(
        !out.is_empty(),
        "an invisible sulfur cube keeps its contained block visible"
    );
    assert!(
        out.iter()
            .all(|v| v.layer & horizon_client::gfx::OIT_ENTITY == 0 && v.color >> 24 == 0xFF),
        "outer shell stays hidden; only opaque contained-block vertices emit"
    );

    // 2. Normal viewer + empty invisible cube: completely hidden.
    game.mobs[0].extra.set_body(None);
    let mut out = Vec::new();
    game.joined_geometry(camera, 0.0, None, &mut out, &mut Vec::new());
    assert!(
        out.is_empty(),
        "an invisible empty sulfur cube is hidden from a normal viewer"
    );

    // 3. Spectator viewer: empty invisible cube shows only translucent outer shell (no inner core),
    //    while a cube with a contained block shows both the opaque block and translucent shell.
    game.set_mode(GameMode::Spectator);
    let mut out = Vec::new();
    game.joined_geometry(camera, 0.0, None, &mut out, &mut Vec::new());
    assert!(
        !out.is_empty(),
        "a spectator sees the empty invisible cube's translucent outer shell"
    );
    assert!(
        out.iter()
            .all(|v| v.layer & horizon_client::gfx::OIT_ENTITY != 0 && v.color >> 24 == 0x26),
        "empty invisible cube omits the inner core in spectator view"
    );

    game.mobs[0].extra.set_body(Some("minecraft:tnt".into()));
    let mut out = Vec::new();
    game.joined_geometry(camera, 0.0, None, &mut out, &mut Vec::new());
    assert!(
        out.iter()
            .any(|v| v.layer & horizon_client::gfx::OIT_ENTITY == 0 && v.color >> 24 == 0xFF),
        "spectator sees the opaque contained block"
    );
    assert!(
        out.iter()
            .any(|v| v.layer & horizon_client::gfx::OIT_ENTITY != 0 && v.color >> 24 == 0x26),
        "spectator also sees the translucent outer shell"
    );

    // 4. Normal viewer + glowing + invisible cube with contained block:
    //    contained block stays visible and receives the glowing outline.
    game.set_mode(GameMode::Survival);
    game.mobs[0].glowing = true;
    game.glowing_vertices.borrow_mut().clear();
    let mut out = Vec::new();
    game.joined_geometry(camera, 0.0, None, &mut out, &mut Vec::new());
    assert!(
        !out.is_empty(),
        "a glowing invisible sulfur cube keeps its contained block visible"
    );
    assert!(
        out.iter()
            .all(|v| v.layer & horizon_client::gfx::OIT_ENTITY == 0 && v.color >> 24 == 0xFF),
        "only the contained block remains visible for a glowing invisible cube"
    );
    assert!(
        !game.glowing_vertices.borrow().is_empty(),
        "the contained block receives the glowing outline"
    );
}

/// `LivingEntityRenderer.submit` skips only an invisible body: the layers that don't check
/// `state.isInvisible` still draw (`HumanoidArmorLayer`'s helmet, `SpiderEyesLayer`'s glowing
/// eyes), while those that do stay hidden (`DrownedOuterLayer`).
#[test]
#[ignore = "daily"]
fn an_invisible_mob_keeps_its_armour_and_eyes() {
    let mut resources = None;
    let mut game = client_game(&mut resources);
    let types = MobTypes::load(&root()).unwrap();
    let camera = glam::DVec3::new(6.5, 65.0, 6.5);
    let mut drawn = |kind: &str, helmet: bool| {
        let kind = Arc::new(types.types[kind].clone());
        let mut mob = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
        mob.invisible = true;
        if helmet {
            mob.extra.set_slot_stack(
                horizon_items::equipment::HEAD,
                Some(horizon_client::items::ItemStack::new(
                    "minecraft:diamond_helmet",
                    1,
                )),
            );
        }
        game.mobs.clear();
        game.mobs.push(mob);
        let mut out = Vec::new();
        game.joined_geometry(camera, 0.0, None, &mut out, &mut Vec::new());
        out
    };

    assert!(
        drawn("minecraft:zombie", false).is_empty(),
        "an invisible zombie's body is hidden"
    );
    assert!(
        !drawn("minecraft:zombie", true).is_empty(),
        "its helmet still draws"
    );
    let eyes = drawn("minecraft:spider", false);
    assert!(!eyes.is_empty(), "an invisible spider's eyes still draw");
    assert!(
        eyes.iter()
            .all(|v| v.light == horizon_client::mobs::render::FULL_BRIGHT),
        "only the full-bright eyes, not the body"
    );
    assert!(
        drawn("minecraft:drowned", false).is_empty(),
        "the drowned's outer layer hides with its body"
    );
}

/// `Minecraft.shouldEntityAppearGlowing`: a spectator holding Highlight Players
/// (`key.spectatorOutlines`) sees every player with the glowing outline in its team
/// colour (white with no team), and no other entity (#20922).
#[test]
#[ignore = "daily"]
fn a_spectator_holding_highlight_players_outlines_players() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.player = Some(
        horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(6.5, 64.0, 6.5)).unwrap(),
    );
    let player_kind = crate::game::perspective::player_type(&root()).unwrap();
    let other = Mob::new(2, player_kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
    let types = MobTypes::load(&root()).unwrap();
    let pig = Mob::new(
        3,
        Arc::new(types.types["minecraft:pig"].clone()),
        Vec3::new(2.5, 64.0, 0.5),
        0.0,
    );
    game.settings
        .keys
        .set("key.spectatorOutlines", "key.keyboard.r");
    game.physical_keys.insert(winit::keyboard::KeyCode::KeyR);

    // Held, but not a spectator: nothing glows.
    assert_eq!(game.mob_outline(&other), None);
    game.set_mode(GameMode::Spectator);
    assert_eq!(game.mob_outline(&other), Some(0xFF_FFFF));
    assert_eq!(game.mob_outline(&pig), None, "only players are highlighted");
    // Released: the outline goes with it.
    game.physical_keys.clear();
    assert_eq!(game.mob_outline(&other), None);
}

/// `GameRenderer.shouldRenderBlockOutline`: a spectator's block outline shows only over a
/// block that shows as interactable in spectator mode (a menu block or a portal), and
/// never over a plain block; a survival player's outline is unchanged.
#[test]
#[ignore = "daily"]
fn a_spectator_outlines_only_interactable_blocks() {
    let mut resources = None;
    let mut game = game(&mut resources);
    for (pos, name) in [
        ([0, 64, 0], "minecraft:barrel"),
        ([1, 64, 0], "minecraft:nether_portal"),
        ([2, 64, 0], "minecraft:stone"),
    ] {
        let state = game.pack.assets.registry.default_state(name).unwrap();
        game.world.set(pos[0], pos[1], pos[2], state).unwrap();
    }
    let hit = |pos: [i32; 3]| crate::game::Hit {
        pos,
        face: [0, 1, 0],
        point: [
            f64::from(pos[0]) + 0.5,
            f64::from(pos[1]) + 1.0,
            f64::from(pos[2]) + 0.5,
        ],
        inside: false,
    };

    game.set_mode(GameMode::Spectator);
    assert!(
        game.block_outline_allowed(&hit([0, 64, 0])),
        "a spectator aiming at a menu block (barrel) renders its outline"
    );
    assert!(
        game.block_outline_allowed(&hit([1, 64, 0])),
        "a spectator aiming at a portal renders its outline"
    );
    assert!(
        !game.block_outline_allowed(&hit([2, 64, 0])),
        "a spectator aiming at a plain block renders no outline"
    );

    game.set_mode(GameMode::Survival);
    assert!(
        game.block_outline_allowed(&hit([2, 64, 0])),
        "a survival player aiming at a plain block still renders its outline"
    );
}

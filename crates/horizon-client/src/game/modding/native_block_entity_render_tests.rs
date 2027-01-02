//! Through real client registration and block entity draws. The sign's board comes
//! from its block model, while only its letters go through the renderer.
use super::{
    Game,
    native_entity_refs::tests::{run_fresh_cases, with_client_game},
};
use glam::{DVec3, Mat4};
use horizon_client::{
    block_entity_render::{BlockAnim, Scene, Submission},
    breaking::CrackSprite,
    chunk::Chunk,
    containers::{BlockEntity, Shelf},
    items::ItemStack,
    signs::{SignData, SignText},
};
use mod_api::{
    BlockEntityDrawContext, BlockEntityPart, BlockKey, BlockPart, ClientHost, Flow, Hooks,
    Registrar, RegistrationContext, RenderBlockEntityPostEvent, RenderBlockEntityPreEvent,
};

const CAMERA: DVec3 = DVec3::new(0.5, 64.0, -2.0);
const HIDE: [i32; 3] = [1, 64, 1];
const SHOW: [i32; 3] = [3, 64, 1];

struct Watch(BlockKey);

fn marker(draw: &mut dyn BlockEntityDrawContext, y: f32) {
    assert!(draw.quad(
        "block/stone",
        [[0., y, 0.], [0., y - 1., 0.], [1., y - 1., 0.], [1., y, 0.]],
        [0., 0., 16., 16.],
        0xffffff,
    ));
}

#[mod_api::horizon_part]
impl BlockPart for Watch {}

#[mod_api::horizon_part]
impl BlockEntityPart for Watch {
    fn render_block_entity_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut RenderBlockEntityPreEvent<'_>,
    ) -> Flow {
        assert_eq!(event.state.block(), self.0);
        if event.block == "minecraft:chest" {
            assert!(event.entity.is_none(), "state-only draw");
        } else {
            assert_eq!(event.entity.unwrap().position(host), Some(event.pos));
        }
        if event.block == "minecraft:oak_shelf" {
            event.draw.spin([0., 1., 0.], [0.5, 0., 0.5], 0., 90.);
            marker(event.draw, 5.);
            event.draw.push();
            event.draw.translate([0., 100., 0.]);
        }
        if event.pos == HIDE {
            return Flow::Cancel;
        }
        Flow::Continue
    }

    fn render_block_entity_post(
        &self,
        _: &dyn ClientHost,
        event: &mut RenderBlockEntityPostEvent<'_>,
    ) {
        assert_eq!(event.pos, SHOW);
        if event.block == "minecraft:oak_shelf" {
            event.draw.spin([0., 1., 0.], [0.5, 0., 0.5], 0., -90.);
            marker(event.draw, 7.);
        }
    }
}

struct Fixture;

#[mod_api::__subscriptions]
impl Hooks for Fixture {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        for name in [
            "minecraft:oak_shelf",
            "minecraft:oak_sign",
            "minecraft:chest",
        ] {
            let block = r.block_key(name);
            r.block_entity_part_on_block(block, Watch(block));
        }
    }
}

fn with_draws(name: &str, test: impl FnOnce(&mut Game<'_>)) {
    if run_fresh_cases(name, "HORIZON_BLOCK_ENTITY_DRAW_CHILD", &["client"]) {
        return;
    }
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new("draws", Box::new(Fixture))].into();
    mod_platform::__private::install(mods.clone());
    crate::game::api_values::install_parts(&mods).unwrap();
    with_client_game(|game| {
        let (client, _server) = horizon_protocol::connection::Pipe::pair();
        game.connect_local(client, "DrawTest").unwrap();
        game.remote.as_mut().unwrap().logged_in = true;
        // Lit, as a received chunk is: an unlit one draws no block entities.
        game.streaming
            .insert_remote(&mut game.world, Chunk::empty(0, 0));
        test(game);
    });
}

fn with_scene(game: &Game<'_>, draws: &dyn Submission, check: impl FnOnce(Scene<'_>)) {
    let scene = Scene {
        camera: CAMERA,
        spyglass_outline: false,
        orientation: glam::Quat::IDENTITY,
        anim: &|_, _| BlockAnim::default(),
        texts: None,
        partial: 0.5,
        game_time: 0,
        max_y: 320,
        world: &game.world,
        sprites: &game.gui.atlas.sprites,
        emissive: &game.gui.atlas.emissive,
        translucent_sprites: &game.gui.atlas.translucent,
        atlas_revision: game.gui.atlas.revision,
        nether: false,
        lid: &|_| 0.0,
        sign: &|pos| game.drawn_sign(pos),
        sign_revision: None,
        banner: &|_, _| {},
        skull: &|_| None,
        glyph: &|c| game.gui.atlas.glyph_cell(c),
        glyphs: (0, 0),
        font: Some(&game.gui.atlas.font),
        dynamic_visible: None,
        submission: Some(draws),
        simple_from: 0,
    };
    check(scene);
}

#[test]
#[ignore = "daily"]
fn canceling_a_sign_hides_only_its_text() {
    with_draws(
        "game::native_block_entity_render_tests::canceling_a_sign_hides_only_its_text",
        |game| {
            let state = game
                .pack
                .assets
                .registry
                .default_state("minecraft:oak_sign")
                .unwrap();
            for [x, y, z] in [HIDE, SHOW] {
                game.world.set(x, y, z, state).unwrap();
                game.world.block_entities.insert(
                    (x, y, z),
                    BlockEntity::Sign(SignData {
                        front: SignText {
                            lines: ["hello".into(), String::new(), String::new(), String::new()],
                            ..Default::default()
                        },
                        ..Default::default()
                    }),
                );
            }
            let draws = game.world_block_draws(CAMERA, 0.5, &[]).unwrap();
            let renderer = game.res.block_entity_render();
            with_scene(game, &draws, |mut scene| {
                let submission = scene.submission.take();
                let mut geometry = Vec::new();
                game.block_model_vertices(state, 0, Mat4::IDENTITY, 0, false, &mut geometry);
                let board = geometry.len();
                assert!(board > 0);
                let hidden = [(HIDE, state.0)];
                renderer.render(&scene, hidden.iter(), &mut geometry);
                assert!(geometry.len() > board, "the same sign normally has letters");
                geometry.truncate(board);
                scene.submission = submission;
                renderer.render(&scene, hidden.iter(), &mut geometry);
                assert_eq!(geometry.len(), board);
                renderer.render(&scene, [(SHOW, state.0)].iter(), &mut geometry);
                assert!(geometry.len() > board, "the next sign still has text");
                assert_eq!(game.drawn_sign(HIDE).unwrap().front.lines[0], "hello");
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn shelf_replacement_keeps_pre_geometry_and_scopes_the_pose() {
    with_draws(
        "game::native_block_entity_render_tests::shelf_replacement_keeps_pre_geometry_and_scopes_the_pose",
        |game| {
            let state = game
                .pack
                .assets
                .registry
                .default_state("minecraft:oak_shelf")
                .unwrap();
            for [x, y, z] in [HIDE, SHOW] {
                game.world.set(x, y, z, state).unwrap();
                let mut shelf = Shelf::default();
                shelf.items[1] = Some(ItemStack::new("minecraft:stick", 1));
                game.world
                    .block_entities
                    .insert((x, y, z), BlockEntity::Shelf(Box::new(shelf)));
            }
            let mut out = Vec::new();
            game.shelf_geometry(CAMERA, &mut out);
            let hidden: Vec<_> = out.iter().filter(|v| v.pos[0] < 2.).collect();
            let shown: Vec<_> = out.iter().filter(|v| v.pos[0] > 2.).collect();
            assert_eq!(hidden.len(), 4, "replacement only");
            let near = |p: [f32; 3], expected: [f32; 3]| {
                assert!(
                    glam::Vec3::from_array(p).abs_diff_eq(expected.into(), 1e-5),
                    "{p:?}"
                );
            };
            near(hidden[0].pos, [0.5, 5., 4.]);
            assert!(shown.len() > 8, "pre, item and post");
            near(shown[0].pos, [2.5, 5., 4.]);
            near(shown[shown.len() - 4].pos, [3.5, 7., 3.]);
            assert!(shown[4..shown.len() - 4].iter().all(|v| v.pos[1] < 2.));
            assert_eq!(game.world.block(1, 64, 1), state);
        },
    );
}

#[test]
#[ignore = "daily"]
fn a_canceled_chest_leaves_no_floating_breaking_overlay() {
    with_draws(
        "game::native_block_entity_render_tests::a_canceled_chest_leaves_no_floating_breaking_overlay",
        |game| {
            let state = game
                .pack
                .assets
                .registry
                .default_state("minecraft:chest")
                .unwrap();
            let cracks = [HIDE, SHOW].map(|pos| {
                let [x, y, z] = pos;
                game.world.set(x, y, z, state).unwrap();
                // A chest can be drawn without having received its block entity data.
                game.world.block_entities.remove(&(x, y, z));
                (pos, CrackSprite::default())
            });
            let draws = game.world_block_draws(CAMERA, 0.5, &cracks).unwrap();
            let renderer = game.res.block_entity_render();
            with_scene(game, &draws, |scene| {
                let mut out = Vec::new();
                for (pos, stage) in cracks {
                    out.clear();
                    renderer.render(&scene, [(pos, state.0)].iter(), &mut out);
                    assert_eq!(out.is_empty(), pos == HIDE);
                    out.clear();
                    renderer.render_breaking(&scene, pos, state.0, stage, &mut out);
                    assert_eq!(out.is_empty(), pos == HIDE);
                }
            });
        },
    );
}

//! A client mod's kept model through the game: kept in a mod's call, drawn by handle as
//! `native_draw_model_part` draws the same tree, before and after a resource reload, and refused
//! for an unknown handle or sprite and after it is freed. Needs the prepared resources.
use super::native_block_entity_draw::BlockEntityDraw;
use glam::{Mat4, Vec3};
use mod_api::{
    CubeListBuilder, Hooks, Identifier, KeptModel, KeptModelError, LayerDefinition, MeshDefinition,
    ModEntry, ModelPart, PartOverride, PartPose,
    content::crash::{ModCall, ModGuard},
};
use mod_platform::testing::with_mods;

/// A mod with no hook: it only uses the API.
struct ApiOnly;

#[mod_api::__subscriptions]
impl Hooks for ApiOnly {}

fn in_mod(id: &'static str) -> ModGuard {
    mod_platform::content::crash::enter_native_mod(ModCall {
        id,
        hook: "client_tick_post",
        part: None,
    })
}

fn draw() -> BlockEntityDraw {
    BlockEntityDraw::posed(
        0.0,
        0,
        0xF0F0,
        [0; 3],
        Mat4::from_translation(Vec3::new(10.0, 0.0, 0.0)),
        (Vec3::Y, Vec3::X),
        Vec::new(),
    )
}

fn tree() -> ModelPart {
    let mut mesh = MeshDefinition::new();
    let root = mesh.root();
    let body = mesh.add_or_replace_child(
        root,
        "body",
        CubeListBuilder::create().add_box([-4.0, 0.0, -2.0], [8.0, 12.0, 4.0]),
        PartPose::offset(0.0, 2.0, 0.0),
    );
    mesh.add_or_replace_child(
        body,
        "arm",
        CubeListBuilder::create().add_box([0.0; 3], [4.0; 3]),
        PartPose::rotation(0.5, 0.0, 0.0),
    );
    LayerDefinition::create(mesh, 64, 64).bake_root()
}

const SPRITE: &str = "entity/zombie/zombie";

#[test]
#[ignore = "daily"]
fn a_kept_model_draws_as_its_tree_before_and_after_a_reload() {
    let mods = vec![ModEntry::new("kept_mod", Box::new(ApiOnly))];
    with_mods(mods.into(), || {
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            let id = Identifier::parse("kept_mod:guard").unwrap();
            let tree = tree();
            assert_eq!(game.keep_model(&id, &tree), Err(KeptModelError::NotOwned));
            let _call = in_mod("kept_mod");
            let model = game.keep_model(&id, &tree).unwrap();
            let mut posed = tree.clone();
            let arm_pose = PartPose::rotation(-1.0, 0.2, 0.0);
            posed
                .get_child_mut("body")
                .unwrap()
                .get_child_mut("arm")
                .unwrap()
                .load_pose(arm_pose);
            let arm = tree.part_index("body/arm").unwrap();
            let parts = [PartOverride::new(arm, arm_pose, true)];
            let by_part = |game: &crate::game::Game<'_>, glint: bool| {
                let mut d = draw();
                game.native_draw_set_glint(&mut d, glint);
                assert!(game.native_draw_model_part(&mut d, &posed, SPRITE, 0xFF_FFFF));
                bytemuck::cast_slice::<_, u8>(&d.into_vertices()).to_vec()
            };
            let by_handle = |game: &crate::game::Game<'_>, model: KeptModel, glint: bool| {
                let mut d = draw();
                game.native_draw_set_glint(&mut d, glint);
                let drawn = game.native_draw_kept_model(&mut d, model, &parts, SPRITE, 0xFF_FFFF);
                (
                    drawn,
                    bytemuck::cast_slice::<_, u8>(&d.into_vertices()).to_vec(),
                )
            };
            for glint in [false, true] {
                assert_eq!(by_handle(game, model, glint), (true, by_part(game, glint)));
            }
            // The sprite's atlas-map entry: a successful reload stages a new atlas while the
            // old one is still installed, so the entry lives at a new address. A failed
            // reload keeps the old atlas (and may schedule no retry), which the vertex
            // comparison below would not notice on its own. The reference form (not
            // `copied()`) is the entry in the live map.
            let sprite_entry = |game: &crate::game::Game<'_>| {
                game.gui
                    .atlas
                    .sprites
                    .get(SPRITE)
                    .map(|rect| rect as *const _ as usize)
            };
            let before_reload = sprite_entry(game);
            assert!(before_reload.is_some(), "the sprite is in the atlas");
            game.spawn_pack_reload(crate::game::packs::ReloadKind::Selection)
                .unwrap();
            let started = std::time::Instant::now();
            while game.pack_reload.is_some() {
                assert!(
                    started.elapsed().as_secs() < 300,
                    "the reload never finished"
                );
                std::thread::sleep(std::time::Duration::from_millis(20));
                game.drive_pack_reload();
            }
            assert_ne!(
                sprite_entry(game),
                before_reload,
                "the reload replaced the resources"
            );
            assert_eq!(
                by_handle(game, model, false),
                (true, by_part(game, false)),
                "after the reload"
            );
            let mut d = draw();
            assert!(!game.native_draw_kept_model(&mut d, model, &[], "kept_mod:entity/none", 0));
            let unknown = KeptModel::new(model.handle + 1000, model.parts);
            assert!(!game.native_draw_kept_model(&mut d, unknown, &[], SPRITE, 0));
            game.free_model(&id).unwrap();
            assert!(!game.native_draw_kept_model(&mut d, model, &[], SPRITE, 0));
            assert!(d.into_vertices().is_empty());
        });
    });
}

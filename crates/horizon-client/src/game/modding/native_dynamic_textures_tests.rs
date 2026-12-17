//! A client mod's standalone GPU dynamic textures and world-draw render-type binding (#19396).
use crate::game::{host::draw::GameDrawContext, native_block_entity_draw::BlockEntityDraw};
use glam::Mat4;
use horizon_client::{
    block_entity_render::diffuse_lights,
    gfx::{
        DYNAMIC_OPAQUE_OVERLAY, DYNAMIC_TRANSLUCENT_OVERLAY, dynamic_texture_handle,
        entity_pixel_test::render_hud,
    },
    hud::{
        HudBatch,
        dynamic_textures::{DynamicRenderTypeKind, DynamicRenderTypes, DynamicTextures},
    },
    mesher::culls_back,
};
use mod_api::{
    DrawContext, DynamicTextureError, GuiEntityLook, GuiEntityView, GuiPlayerSkinError, Hooks,
    Identifier, ModEntry, PlayerModel, RenderAssets,
    content::crash::{ModCall, ModGuard},
};
use mod_platform::testing::with_mods;

const SIZE: [u32; 2] = [64, 64];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const BLACK: [u8; 4] = [0, 0, 0, 255];

/// A mod with no hook and no mixin: it only uses the API.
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

#[test]
fn render_type_handles_are_memoized_per_kind_and_texture_id() {
    let mut table = DynamicRenderTypes::default();
    let tex_a = Identifier::parse("api-only:screen/a").unwrap();
    let tex_b = Identifier::parse("api-only:screen/b").unwrap();

    let solid_a1 = table.intern(DynamicRenderTypeKind::EntitySolid, &tex_a);
    let solid_a2 = table.intern(DynamicRenderTypeKind::EntitySolid, &tex_a);
    let cutout_a = table.intern(DynamicRenderTypeKind::EntityCutout, &tex_a);
    let trans_a = table.intern(DynamicRenderTypeKind::EntityTranslucent, &tex_a);
    let solid_b = table.intern(DynamicRenderTypeKind::EntitySolid, &tex_b);

    assert_eq!(solid_a1, solid_a2);
    assert_ne!(solid_a1, cutout_a);
    assert_ne!(solid_a1, trans_a);
    assert_ne!(cutout_a, trans_a);
    assert_ne!(solid_a1, solid_b);

    assert_eq!(
        table.get(solid_a1),
        Some((DynamicRenderTypeKind::EntitySolid, "api-only:screen/a"))
    );
    assert_eq!(
        table.get(trans_a),
        Some((
            DynamicRenderTypeKind::EntityTranslucent,
            "api-only:screen/a"
        ))
    );
}

#[test]
fn textured_quad_validates_live_texture_hand_draw_and_encodes_handle() {
    let atlas = horizon_client::hud::HudAtlas::boot();
    let mut textures = DynamicTextures::default();
    let mut render_types = DynamicRenderTypes::default();
    let tex_id = Identifier::parse("api-only:monitor/feed").unwrap();
    let solid_rt = render_types.intern(DynamicRenderTypeKind::EntitySolid, &tex_id);
    let trans_rt = render_types.intern(DynamicRenderTypeKind::EntityTranslucent, &tex_id);

    let corners = [
        [0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [1.0, 1.0, 0.0],
    ];
    let uv = [[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]];

    let submit = |draw: &mut BlockEntityDraw,
                  rt: mod_api::RenderTypeRef,
                  c: [[f32; 3]; 4],
                  u: [[f32; 2]; 4],
                  textures: &DynamicTextures| {
        let Some((kind, name)) = render_types.get(rt) else {
            return false;
        };
        let Some((handle, _)) = textures.lookup(name) else {
            return false;
        };
        draw.test_dynamic_textured_quad(kind, handle, c, u, 0xFF_FFFF)
    };

    let mut draw = BlockEntityDraw::posed(
        0.0,
        0,
        0x00F0_00F0,
        [0; 3],
        Mat4::IDENTITY,
        diffuse_lights(false),
        Vec::new(),
    );
    // Texture not yet created -> refused, no vertices.
    assert!(!submit(&mut draw, solid_rt, corners, uv, &textures));
    assert!(draw.vertices_len() == 0);

    // Create the dynamic texture.
    textures
        .create(
            &atlas,
            Some("api-only"),
            &tex_id,
            [16, 16],
            &GREEN.repeat(16 * 16),
        )
        .unwrap();
    let (handle, _) = textures.lookup("api-only:monitor/feed").unwrap();

    // Non-finite corner or UV -> refused.
    let mut bad_corners = corners;
    bad_corners[0][0] = f32::NAN;
    assert!(!submit(&mut draw, solid_rt, bad_corners, uv, &textures));
    let mut bad_uv = uv;
    bad_uv[1][1] = f32::INFINITY;
    assert!(!submit(&mut draw, solid_rt, corners, bad_uv, &textures));
    assert_eq!(draw.vertices_len(), 0);

    // First-person hand draw -> refused.
    let mut hand_draw = BlockEntityDraw::posed(
        0.0,
        0,
        0x00F0_00F0,
        [0; 3],
        Mat4::IDENTITY,
        diffuse_lights(false),
        Vec::new(),
    )
    .for_hand();
    assert!(!submit(&mut hand_draw, solid_rt, corners, uv, &textures));
    assert_eq!(hand_draw.vertices_len(), 0);

    // Valid solid and translucent quads emit 4 vertices each with unit UVs and encoded handle.
    assert!(submit(&mut draw, solid_rt, corners, uv, &textures));
    assert!(submit(&mut draw, trans_rt, corners, uv, &textures));
    let verts = draw.into_vertices();
    assert_eq!(verts.len(), 8);
    assert_eq!(verts[0].layer, DYNAMIC_OPAQUE_OVERLAY);
    assert_eq!(dynamic_texture_handle(&verts[0]), handle);
    assert_eq!(verts[0].uv, [0.0, 0.0]);
    assert_eq!(verts[2].uv, [1.0, 1.0]);
    assert!(culls_back(verts[0].normal));

    assert_eq!(verts[4].layer, DYNAMIC_TRANSLUCENT_OVERLAY);
    assert_eq!(dynamic_texture_handle(&verts[4]), handle);
    assert!(!culls_back(verts[4].normal));

    // Unlit textured_quad emits FULL_BRIGHT light and full-brightness tint even at light 0.
    let mut unlit_draw = BlockEntityDraw::posed(
        0.0,
        0,
        0,
        [0; 3],
        Mat4::IDENTITY,
        diffuse_lights(false),
        Vec::new(),
    );
    unlit_draw.test_set_unlit(true);
    assert!(submit(&mut unlit_draw, trans_rt, corners, uv, &textures));
    assert!(submit(&mut unlit_draw, solid_rt, corners, uv, &textures));
    let unlit_verts = unlit_draw.into_vertices();
    assert_eq!(unlit_verts.len(), 8);
    for v in &unlit_verts {
        assert_eq!(v.light, horizon_client::mobs::render::FULL_BRIGHT);
        assert_eq!(v.color, 0xFFFF_FFFF);
    }
    assert!(!culls_back(unlit_verts[0].normal));
    assert!(culls_back(unlit_verts[4].normal));

    // Releasing the texture makes future submissions return false.
    textures.free(Some("api-only"), &tex_id).unwrap();
    let mut after = BlockEntityDraw::posed(
        0.0,
        0,
        0x00F0_00F0,
        [0; 3],
        Mat4::IDENTITY,
        diffuse_lights(false),
        Vec::new(),
    );
    assert!(!submit(&mut after, solid_rt, corners, uv, &textures));
}

#[test]
#[ignore = "daily"]
fn title_previews_an_owned_skin_with_both_models_and_outer_layers() {
    let mods = vec![ModEntry::new("api-only", Box::new(ApiOnly))];
    with_mods(mods.into(), || {
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            let saves = tempfile::tempdir().unwrap();
            game.show_title(game.new_title(saves.path().to_path_buf()));
            assert!(game.player.is_none() && game.player_model.is_none());
            let skin = Identifier::parse("api-only:preview/skin").unwrap();
            let wrong_size = Identifier::parse("api-only:preview/wrong-size").unwrap();
            let view = GuiEntityView::new(
                [9.0, 7.0, 55.0, 57.0],
                24.0,
                0.0,
                GuiEntityLook::At([32.0, 32.0]),
            );
            let mut refused = HudBatch::scratch(SIZE);
            assert_eq!(
                GameDrawContext::new(game, &mut refused).player_skin(
                    &skin,
                    PlayerModel::Slim,
                    view
                ),
                Err(GuiPlayerSkinError::BadTexture),
            );
            let _call = in_mod("api-only");
            let mut rgba = GREEN.repeat(64 * 64);
            for y in 8..16 {
                for x in 40..48 {
                    let at = (y * 64 + x) * 4;
                    rgba[at..at + 4].copy_from_slice(&[255, 0, 255, 255]);
                }
            }
            game.create_dynamic_texture(&skin, 64, 64, &rgba).unwrap();
            game.create_dynamic_texture(&wrong_size, 16, 16, &GREEN.repeat(16 * 16))
                .unwrap();
            assert_eq!(
                GameDrawContext::new(game, &mut refused).player_skin(
                    &wrong_size,
                    PlayerModel::Slim,
                    view
                ),
                Err(GuiPlayerSkinError::BadTexture),
            );
            assert!(refused.vertices.is_empty());

            let commands = game.dynamic_textures.take_commands();
            let draw = |model| {
                let mut batch = HudBatch::scratch(SIZE);
                batch.dynamic_commands = commands.clone();
                batch.dynamic_store = Some(Default::default());
                GameDrawContext::new(game, &mut batch)
                    .player_skin(&skin, model, view)
                    .unwrap();
                let pixels = render_hud(&batch, &game.gui.atlas, SIZE).expect("player skin draw");
                let colors = pixels.as_chunks::<4>().0;
                assert!(colors.iter().any(|p| p[1] > 80 && p[0] == 0));
                assert!(colors.iter().any(|p| p[0] > 80 && p[2] > 80 && p[1] == 0));
                assert_eq!(pixel(&pixels, 32, 58), BLACK, "box clipping");
                pixels
            };
            assert_ne!(draw(PlayerModel::Slim), draw(PlayerModel::Wide));
        });
    });
}

fn pixel(pixels: &[u8], x: u32, y: u32) -> [u8; 4] {
    pixels[((y * SIZE[0] + x) * 4) as usize..][..4]
        .try_into()
        .unwrap()
}

#[test]
#[ignore = "daily"]
fn a_mods_dynamic_texture_draws_under_its_id_until_it_is_freed() {
    let mods = vec![ModEntry::new("api-only", Box::new(ApiOnly))];
    with_mods(mods.into(), || {
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            let (id, name) = (
                Identifier::parse("api-only:emoji/green").unwrap(),
                "api-only:emoji/green",
            );
            let rgba = GREEN.repeat(16 * 16);
            assert_eq!(
                game.create_dynamic_texture(&id, 16, 16, &rgba),
                Err(DynamicTextureError::NotOwned),
                "outside a mod's call no mod owns the id"
            );
            let _call = in_mod("api-only");
            game.create_dynamic_texture(&id, 16, 16, &rgba).unwrap();
            let rt = game.entity_solid(&id);
            assert_eq!(rt, game.entity_solid(&id), "render type is memoized");
            let mut batch = HudBatch::scratch(SIZE);
            batch.dynamic_commands = game.dynamic_textures.take_commands();
            batch.dynamic_store = Some(game.dynamic_textures.gpu_store());
            assert!(game.gui_sprite(&id).is_some());
            let (src, dst) = ([32.0, 0.0, 16.0, 16.0], [16.0, 16.0, 32.0, 32.0]);
            assert!(game.native_sprite(&mut batch, name, src, dst, None));
            let pixels = render_hud(&batch, &game.gui.atlas, SIZE).expect("software Vulkan draw");
            assert_eq!(pixel(&pixels, 32, 32), GREEN, "the mod's image");
            assert_eq!(pixel(&pixels, 4, 4), BLACK, "outside the sprite");
            game.free_dynamic_texture(&id).unwrap();
            let mut batch = HudBatch::scratch(SIZE);
            assert!(!game.native_sprite(&mut batch, name, src, dst, None));
        });
    });
}

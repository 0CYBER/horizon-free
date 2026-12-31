//! `WorldSink`'s tags for a resource pack's `core/item` and `core/entity`.

use super::*;
use crate::block_entity_render::diffuse_lights;
use crate::hud::CoreModels;

fn quad(entity_sprite: Option<[f32; 2]>, oit: bool) -> ItemQuad {
    ItemQuad {
        pos: [Vec3::ZERO, Vec3::X, Vec3::new(1.0, 1.0, 0.0), Vec3::Y],
        uv: [[0.1, 0.2], [0.3, 0.2], [0.3, 0.4], [0.1, 0.4]],
        foil_uv: [[0.0; 2]; 4],
        gui_glint_uv: None,
        gui_blocks: false,
        normal: Vec3::Z,
        color: 0xFF80_4020,
        foil: Foil::None,
        nested: false,
        light_emission: 0,
        cull_back: false,
        translucent: false,
        oit,
        entity_sprite,
    }
}

fn draw(q: ItemQuad, lights: Option<(Vec3, Vec3)>, core: CoreModels) -> Vec<Vertex> {
    let mut out = Vec::new();
    WorldSink {
        out: &mut out,
        light: 0x00F0_00F0,
        lights,
        glint: None,
        tier: 0,
        core,
    }
    .quad(q);
    out
}

const BOTH: CoreModels = CoreModels {
    item: true,
    entity: true,
};

#[test]
fn without_pack_shaders_a_quad_stays_baked() {
    let level = Some(diffuse_lights(false));
    for q in [quad(None, false), quad(Some([0.25, 0.5]), true)] {
        let v = draw(q, level, CoreModels::default());
        assert!(
            v.iter()
                .all(|v| v.normal == [0; 4] && v.glint_uv == [0.0; 2])
        );
        assert_eq!(v[0].color, shaded(q.color, q.normal, level));
    }
}

#[test]
fn a_plain_item_quad_carries_its_normal_and_baked_shade_for_core_item() {
    let lights = diffuse_lights(false);
    let v = draw(quad(None, false), Some(lights), BOTH);
    let shade = diffuse(Vec3::Z, lights);
    assert!(v.iter().all(|v| {
        v.glint_uv == [shade, crate::gfx::CORE_ITEM_QUAD] && v.normal == [0, 0, 127, 0]
    }));
    // The native draw still sees the baked colour.
    assert_eq!(v[0].color, shaded(0xFF80_4020, Vec3::Z, Some(lights)));
}

#[test]
fn a_translucent_item_quad_is_tagged_on_its_own_sheet() {
    // `RenderPipelines.item`: every `ItemRenderPipelineVariant` is built from core/item.
    let lights = diffuse_lights(false);
    let translucent = |entity_sprite| ItemQuad {
        translucent: true,
        ..quad(entity_sprite, false)
    };
    let v = draw(translucent(None), Some(lights), BOTH);
    let shade = diffuse(Vec3::Z, lights);
    assert!(v.iter().all(|v| {
        v.layer == crate::gfx::TRANSLUCENT_ITEM_OVERLAY
            && v.glint_uv == [shade, crate::gfx::CORE_ITEM_QUAD]
            && v.normal == [0, 0, 127, 0]
    }));
    // core/entity's pass blends nothing: a special model's stays native.
    let v = draw(translucent(Some([0.25, 0.5])), Some(lights), BOTH);
    assert!(v.iter().all(|v| v.glint_uv == [0.0; 2]));
}

#[test]
fn a_special_model_quad_names_its_entity_image_for_core_entity() {
    let v = draw(
        quad(Some([0.25, 0.5]), true),
        Some(diffuse_lights(true)),
        BOTH,
    );
    for v in &v {
        // Unshaded ABGR, shaded by the normal on the GPU as an entity model's quad.
        assert_eq!(v.color, 0xFF20_4080);
        assert_eq!(v.normal, [0, 0, 127, 127]);
        assert_eq!(v.glint_uv, [0.25, -0.5]);
        // entityTranslucent's OIT mark would keep it out of the pack's pass.
        assert_eq!(v.layer, 0);
    }
}

#[test]
fn other_lights_keep_the_baked_quad() {
    let other = (Vec3::X, Vec3::Y);
    for q in [quad(None, false), quad(Some([0.25, 0.5]), false)] {
        let v = draw(q, Some(other), BOTH);
        assert!(
            v.iter()
                .all(|v| v.normal == [0; 4] && v.glint_uv == [0.0; 2])
        );
    }
}

#[test]
fn a_tagged_cutout_quad_keeps_opaque_vertex_alpha() {
    // #22148: a bare-RGB tint on a cutout quad reaches the pipeline opaque.
    let q = ItemQuad {
        color: 0x0080_4020,
        ..quad(Some([0.25, 0.5]), false)
    };
    let v = draw(q, Some(diffuse_lights(false)), BOTH);
    assert!(v.iter().all(|v| v.color == 0xFF20_4080));
}

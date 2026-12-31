//! Inventory / GUI entity preview projection, lighting, and glint quads.

/// `Lighting.Entry.ENTITY_IN_UI` through the entity shader's
/// `minecraft_mix_light`: the two inventory lights, (0.2, -1, 1) and
/// (-0.2, -1, 0), with the 0.6 light power and 0.4 ambient. `normal` is the
/// face's outward normal in the preview's screen space (x right, y down, z
/// towards the viewer), where a face that looks up has a negative y.
pub fn entity_in_ui_shade(normal: glam::Vec3) -> f32 {
    const LIGHT_0: glam::Vec3 = glam::Vec3::new(0.2, -1.0, 1.0);
    const LIGHT_1: glam::Vec3 = glam::Vec3::new(-0.2, -1.0, 0.0);
    let light = LIGHT_0.normalize().dot(normal).max(0.0) + LIGHT_1.normalize().dot(normal).max(0.0);
    (light * 0.6 + 0.4).min(1.0)
}

pub type PreviewQuad = (f32, [[f32; 3]; 4], [[f32; 2]; 4], u32, Option<u32>);

pub fn player_preview_quads(
    verts: Vec<horizon_client_render::render_geometry::Vertex>,
    gui: glam::Mat4,
    fire: Option<(f32, f32)>,
    sprites: &std::collections::HashMap<String, horizon_client::hud::Rect>,
) -> Vec<PreviewQuad> {
    player_preview_quads_no_cull(verts, gui, fire, sprites, &[])
}

/// `player_preview_quads` where the faces of the vertices in `no_cull` are
/// kept when they look away (a `NoCull` render type); their light still comes
/// from the face's own outward normal, as the vertex normal gives it.
pub fn player_preview_quads_no_cull(
    mut verts: Vec<horizon_client_render::render_geometry::Vertex>,
    gui: glam::Mat4,
    fire: Option<(f32, f32)>,
    sprites: &std::collections::HashMap<String, horizon_client::hud::Rect>,
    no_cull: &[std::ops::Range<usize>],
) -> Vec<PreviewQuad> {
    let flame_start = verts.len();
    if let Some((width, height)) = fire {
        horizon_client::fire_render::flames(
            [0.0; 3],
            width,
            height,
            glam::DVec3::ZERO,
            0.0,
            sprites,
            0xff,
            &mut verts,
        );
    }
    let mut quads: Vec<PreviewQuad> = Vec::new();
    for (index, q) in verts.as_chunks::<4>().0.iter().enumerate() {
        if q[0].layer & 0xffff == horizon_client::mobs::render::ARMOR_GLINT_ONLY {
            continue;
        }
        let p: [glam::Vec3; 4] =
            std::array::from_fn(|i| gui.transform_point3(glam::Vec3::from_array(q[i].pos)));
        let n = (p[1] - p[0]).cross(p[2] - p[0]);
        // The winding gives inward normals: faces with n.z >= 0 point away.
        let back = n.z >= 0.0;
        if back && !no_cull.iter().any(|range| range.contains(&(index * 4))) {
            continue;
        }
        let n = n.normalize_or_zero();
        let shade = if index * 4 >= flame_start {
            1.0
        } else {
            entity_in_ui_shade(-n)
        };
        let c = q[0].color;
        let ch = |s: u32| ((((c >> s) & 255) as f32 * shade) as u32) << s;
        let color = (c & 0xFF00_0000) | ch(0) | ch(8) | ch(16);
        let depth = p.iter().map(|v| v.z).sum::<f32>() / 4.0;
        let (mut pos, mut uv) = (p.map(|v| v.to_array()), std::array::from_fn(|i| q[i].uv));
        if back {
            // Seen from behind: the same quad in the opposite winding.
            pos.reverse();
            uv.reverse();
        }
        let dynamic_handle = horizon_client::gfx::is_dynamic_overlay(q[0].layer)
            .then(|| horizon_client::gfx::dynamic_texture_handle(&q[0]));
        quads.push((depth, pos, uv, color, dynamic_handle));
    }
    // Keep far-to-near order for translucent faces; opaque overlap uses depth.
    quads.sort_by(|a, b| a.0.total_cmp(&b.0));
    quads
}

/// One glint face of a GUI model: its corners, the face's atlas UV (the mask),
/// the transformed glint UV, and whether it is the armour's glint.
pub type PreviewGlint = ([[f32; 3]; 4], [[f32; 2]; 4], [[f32; 2]; 4], bool);

/// `EquipmentLayerRenderer.renderLayers`' glint on a GUI model: the faces of
/// the layers drawn with a glint render type because their stack `hasFoil`,
/// `armorCutoutNoCullGlint` and the trim's `trimmedArmorGlint`
/// (`mobs::render::ARMOR_GLINT`, which `armor_layers` gives a foil piece's
/// trim too; the model UV in `glint_uv`, scrolled here by
/// `ARMOR_ENTITY_GLINT_TEXTURING`), and the items' glint (overlays 7, 8 and
/// 33; `glint_uv` already transformed). Each face is culled and turned as
/// `player_preview_quads_no_cull` does with it.
pub fn preview_glint_quads(
    verts: &[horizon_client::mesher::Vertex],
    gui: glam::Mat4,
    no_cull: &[std::ops::Range<usize>],
    frame: horizon_client::item_render::GlintFrame,
) -> Vec<PreviewGlint> {
    let armor_glint = horizon_client::item_render::Glint {
        speed: frame.speed,
        alpha: frame.alpha,
        millis: frame.millis,
        scale: 0.16,
    };
    let mut out = Vec::new();
    for (index, q) in verts.as_chunks::<4>().0.iter().enumerate() {
        let armor = match q[0].layer & 0xffff {
            horizon_client::mobs::render::ARMOR_GLINT
            | horizon_client::mobs::render::ARMOR_GLINT_ONLY => true,
            7 | 8 | horizon_client::gfx::TRANSLUCENT_GLINT_ITEM_OVERLAY => false,
            _ => continue,
        };
        let p: [glam::Vec3; 4] =
            std::array::from_fn(|i| gui.transform_point3(glam::Vec3::from_array(q[i].pos)));
        let back = (p[1] - p[0]).cross(p[2] - p[0]).z >= 0.0;
        if back && !no_cull.iter().any(|range| range.contains(&(index * 4))) {
            continue;
        }
        let mut pos = p.map(|v| v.to_array());
        let mut uv: [[f32; 2]; 4] = std::array::from_fn(|i| q[i].uv);
        let mut glint_uv: [[f32; 2]; 4] = std::array::from_fn(|i| {
            if armor {
                armor_glint.uv(q[i].glint_uv)
            } else {
                q[i].glint_uv
            }
        });
        if back {
            pos.reverse();
            uv.reverse();
            glint_uv.reverse();
        }
        out.push((pos, uv, glint_uv, armor));
    }
    out
}

/// `GuiEntityRenderer.renderToTexture`: a GUI model into `batch` in the box
/// `clip`, its faces with a depth buffer, then their glint over them in the
/// same pass.
pub fn emit_preview(
    batch: &mut horizon_client::hud::HudBatch,
    quads: Vec<PreviewQuad>,
    glints: Vec<PreviewGlint>,
    clip: [f32; 4],
) {
    let start = batch.vertices.len();
    let mut has_dynamic = false;
    for &(_, p, uv, color, handle) in &quads {
        batch.quad_3d(p, uv, color);
        has_dynamic |= handle.is_some();
    }
    let glint = batch.vertices.len();
    for (p, uv, glint_uv, armor) in glints {
        batch.quad_3d_glint(p, uv, glint_uv, armor);
    }
    if has_dynamic {
        batch.depth_materials_glint_since(start, glint, clip, quads.iter().map(|q| q.4));
    } else {
        batch.depth_glint_since(start, glint, clip);
    }
}

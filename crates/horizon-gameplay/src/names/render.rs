//! Name tag billboard projection and quad submission (`SubmitNodeCollection.submitNameTag`).

use super::{
    Marks, NAME_TAG_UNIT, NameTagLayouts, NamesHost, collect_name_tags, faded_name_tag_alpha,
    see_through_name_tag_light,
};
use horizon_client::{
    block_entity_render::vertex_light,
    font::Patch,
    hud::{HudBatch, HudVertex},
    mesher::Vertex,
    text::Text,
};

/// `SubmitNodeCollection.submitNameTag`: a discrete name is drawn once,
/// faded, on its background; any other in full over the world, its faded
/// copy and background in `see_through`, over everything.
pub fn name_tag_geometry<H: NamesHost + ?Sized>(
    h: &mut H,
    camera: glam::DVec3,
    alpha: f64,
    out: &mut Vec<Vertex>,
    see_through: &mut Vec<Vertex>,
) {
    let tags = collect_name_tags(
        h,
        camera,
        alpha,
        !mod_api::__private::mods().is_empty(),
        h.view_frustum(),
    );
    if tags.is_empty() {
        let mut layouts = h.take_name_tag_layouts();
        if !layouts.lines.is_empty() {
            layouts.begin_frame(h.gui_atlas());
            layouts.end_frame();
        }
        h.set_name_tag_layouts(layouts);
        return;
    }
    let mut patches = Vec::new();
    let mut layouts = h.take_name_tag_layouts();
    layouts.begin_frame(h.gui_atlas());
    let mut batch = layouts.batch.take().unwrap_or_else(|| {
        HudBatch::new(
            [1, 1],
            horizon_client::hud::GuiScale {
                requested: 1,
                unicode: false,
            },
        )
    });
    for tag in tags {
        let o = tag.at - camera;
        let faded = faded_name_tag_alpha(tag.faded_alpha);
        if tag.discrete {
            h.mark_translucent_entity(out.len(), "minecraft:name_tag");
            let light = vertex_light(tag.light);
            styled_name_tag_quads_into(
                h,
                o,
                &tag.lines,
                faded,
                true,
                0,
                light,
                NAME_TAG_UNIT,
                out,
                tag.marks,
                Some(&mut layouts),
                &mut batch,
                &mut patches,
            );
            continue;
        }
        let lit = see_through_name_tag_light(tag.light, tag.exact_light);
        h.mark_entity(out.len(), "minecraft:name_tag");
        let light = vertex_light(lit);
        styled_name_tag_quads_into(
            h,
            o,
            &tag.lines,
            0xFF,
            false,
            0,
            light,
            NAME_TAG_UNIT,
            out,
            tag.marks,
            Some(&mut layouts),
            &mut batch,
            &mut patches,
        );
        styled_name_tag_quads_into(
            h,
            o,
            &tag.lines,
            faded,
            true,
            2,
            0,
            NAME_TAG_UNIT,
            see_through,
            tag.marks,
            Some(&mut layouts),
            &mut batch,
            &mut patches,
        );
    }
    batch.vertices.clear();
    batch.patches.clear();
    batch.blends.clear();
    layouts.batch = Some(batch);
    layouts.end_frame();
    h.set_name_tag_layouts(layouts);
    h.extend_map_patches(patches);
}

/// The lines of one name tag, `o` from the camera: the text at
/// `text_alpha` in its layer, on the translucent black background when `background`.
pub fn name_tag_quads<H: NamesHost + ?Sized>(
    h: &H,
    o: glam::DVec3,
    lines: &[(Text, f64)],
    text_alpha: u32,
    background: bool,
    text_layer: u32,
    light: u32,
    unit: f32,
    out: &mut Vec<Vertex>,
) -> Vec<Patch> {
    let mut batch = HudBatch::new(
        [1, 1],
        horizon_client::hud::GuiScale {
            requested: 1,
            unicode: false,
        },
    );
    let mut patches = Vec::new();
    styled_name_tag_quads_into(
        h,
        o,
        lines,
        text_alpha,
        background,
        text_layer,
        light,
        unit,
        out,
        Marks::default(),
        None,
        &mut batch,
        &mut patches,
    );
    patches
}

/// Camera basis `(right, up, away)` for camera-facing world text billboards, honoring
/// posed rotation, third-person front view, and camera roll.
pub fn name_tag_camera_basis<H: NamesHost + ?Sized>(
    h: &H,
) -> (glam::DVec3, glam::DVec3, glam::Vec3) {
    let (yaw_base, pitch_base) = h.yaw_pitch();
    let (view_yaw, view_pitch) = match h.posed_rotation() {
        Some(rotation) => rotation,
        None if h.camera_type() == mod_api::CameraType::ThirdPersonFront => {
            (yaw_base + 180.0, -pitch_base)
        }
        None => (yaw_base, pitch_base),
    };
    let (yaw, pitch) = (
        f64::from(view_yaw).to_radians(),
        f64::from(view_pitch).to_radians(),
    );
    let forward = glam::DVec3::new(
        -yaw.sin() * pitch.cos(),
        -pitch.sin(),
        yaw.cos() * pitch.cos(),
    );
    let right = forward.cross(glam::DVec3::Y).normalize_or_zero();
    let up = right.cross(forward).normalize_or_zero();
    let posed_roll = h.posed_roll();
    let (right, up) = if posed_roll == 0.0 {
        (right, up)
    } else {
        let (sin, cos) = posed_roll.to_radians().sin_cos();
        let (sin, cos) = (f64::from(sin), f64::from(cos));
        (right * cos - up * sin, right * sin + up * cos)
    };
    let away = forward.as_vec3() * 0.002;
    (right, up, away)
}

/// Project pre-laid-out 2D name-tag HUD vertices (6 per quad) into camera-facing 3D world
/// quads, using the same basis and text shader layer as [`name_tag_quads`].
pub fn project_name_tag_quads<H: NamesHost + ?Sized>(
    h: &H,
    o: glam::DVec3,
    lift: f64,
    unit: f32,
    vertices: &[HudVertex],
    behind: usize,
    out: &mut Vec<Vertex>,
) {
    let text_layer = if h.gui_atlas().text_shaders.has_normal() {
        horizon_client::gfx::WORLD_TEXT_OVERLAY
    } else {
        0
    };
    let (right, up, away) = name_tag_camera_basis(h);
    let origin = (o + glam::DVec3::new(0.0, lift, 0.0)).as_vec3();
    let (r, u) = (right.as_vec3() * unit, up.as_vec3() * unit);
    let at = |x: f32, y: f32| origin + r * x - u * y;
    let quads = vertices.as_chunks::<6>().0;
    out.reserve(quads.len() * 4);
    for (i, quad) in quads.iter().enumerate() {
        let shift = if i * 6 < behind {
            away
        } else {
            glam::Vec3::ZERO
        };
        for v in [quad[5], quad[2], quad[1], quad[0]] {
            out.push(v.world_text_vertex(
                (at(v.pos[0], v.pos[1]) + shift).to_array(),
                text_layer,
                0,
            ));
        }
    }
}

/// [`name_tag_quads`], with Horizon's marks on the last line (the name).
pub fn styled_name_tag_quads_into<H: NamesHost + ?Sized>(
    h: &H,
    o: glam::DVec3,
    lines: &[(Text, f64)],
    text_alpha: u32,
    background: bool,
    text_layer: u32,
    light: u32,
    unit: f32,
    out: &mut Vec<Vertex>,
    marks: Marks,
    mut layouts: Option<&mut NameTagLayouts>,
    batch: &mut HudBatch,
    patches: &mut Vec<Patch>,
) {
    let atlas = h.gui_atlas();
    let text_layer = if text_layer == 0 && atlas.text_shaders.has_normal() {
        horizon_client::gfx::WORLD_TEXT_OVERLAY
    } else {
        text_layer
    };
    const BACKGROUND: u32 = 0x3F00_0000;
    let (right, up, away) = name_tag_camera_basis(h);
    batch.patches.clear();
    let last = lines.len().saturating_sub(1);
    for (n, (text, lift)) in lines.iter().enumerate() {
        let o = (o + glam::DVec3::new(0.0, *lift, 0.0)).as_vec3();
        let (r, u) = (right.as_vec3() * unit, up.as_vec3() * unit);
        let at = |x: f32, y: f32| o + r * x - u * y;
        let y0 = if text.eq_plain("deadmau5") {
            -10.0
        } else {
            0.0
        };
        batch.vertices.clear();
        let behind = match layouts.as_deref_mut() {
            Some(layouts) => layouts.name_tag(batch, atlas, text, y0, text_alpha, background),
            None => batch.name_tag(
                atlas,
                text,
                y0,
                text_alpha << 24 | 0xFF_FFFF,
                if background { BACKGROUND } else { 0 },
            ),
        };
        if let Some(mark) = marks.mark.filter(|_| n == last) {
            let x = -atlas.font.width_text(text) / 2.0 - 10.0;
            for &(mx, my, w, h_px, argb) in mark {
                let a = text_alpha * (argb >> 24) / 255;
                batch.fill(
                    atlas,
                    x + f32::from(mx),
                    y0 + f32::from(my),
                    f32::from(w),
                    f32::from(h_px),
                    horizon_client::hud_layout::abgr(a << 24 | argb & 0xFF_FFFF),
                );
            }
        }
        if let Some(style) = marks.style.filter(|_| n == last) {
            let width = atlas.font.width_text(text);
            let x = -width / 2.0;
            let alpha = text_alpha << 24;
            batch.rect_uv(x + width + 2.0, y0, 8.0, 8.0, style.mark, alpha | 0xFF_FFFF);
            batch.fill(
                atlas,
                x - 1.0,
                y0 + 9.0,
                width + 1.0,
                1.0,
                horizon_client::hud_layout::abgr(alpha | style.line),
            );
        }

        for (i, quad) in batch.vertices.as_chunks::<6>().0.iter().enumerate() {
            let shift = if i * 6 < behind {
                away
            } else {
                glam::Vec3::ZERO
            };
            for v in [quad[5], quad[2], quad[1], quad[0]] {
                out.push(v.world_text_vertex(
                    (at(v.pos[0], v.pos[1]) + shift).to_array(),
                    text_layer,
                    light,
                ));
            }
        }
    }
    patches.append(&mut batch.patches);
}

//! Native terrain-sheet models with explicit material and UV policy.
use crate::{gfx, mesher::Vertex, models::catalog::BakedFace};
use glam::{Mat3, Mat4, Vec3};
use horizon_assets::bake::RenderType;
fn same_sprite(left: &str, right: &str) -> bool {
    left.strip_prefix("minecraft:").unwrap_or(left)
        == right.strip_prefix("minecraft:").unwrap_or(right)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NativeModelMaterial {
    /// Use each baked quad's material; unsupported/tripwire quads fail the whole call.
    #[default]
    Model,
    Solid,
    Cutout,
    CutoutMipped,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NativeModelShade {
    /// Respect the baked quad's directional-shading flag.
    #[default]
    Model,
    Off,
    /// The level's two entity light directions, even at full block/sky light.
    Entity,
}

/// Transform UVs only on the explicitly named original sprite, in unit-sprite coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NativeModelUvShift<'a> {
    pub source_sprite: &'a str,
    pub target_sprite: &'a str,
    pub scale: [f32; 2],
    pub offset: [f32; 2],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NativeModelRenderOptions<'a> {
    pub material: NativeModelMaterial,
    pub shade: NativeModelShade,
    pub uv_shift: Option<NativeModelUvShift<'a>>,
    /// Optional compatibility policy applied toward each face's UV bounds center before shifting.
    /// Zero retains the baked UVs. For an older JSON FaceBakery use its actual atlas shrink ratio;
    /// OBJ loaders that do not shrink UVs must keep zero.
    pub uv_shrink_ratio: f32,
    /// RGB multiplier on quads with a tint index; other quads keep their baked color.
    pub tint: u32,
    /// Packed `0xAARRGGBB` multiplier across every quad after baked colour and `tint`, alpha
    /// included. White (`0xFFFF_FFFF`) skips the multiply; alpha below `0xFF` draws translucent.
    pub color: u32,
    /// Bitmask of hidden faces, bits `0..=5` in `Direction` order (down, up, north, south, west,
    /// east). A face whose `cull` side is set is skipped; a face with no `cull` side is kept.
    pub hidden_faces: u8,
}
impl Default for NativeModelRenderOptions<'_> {
    fn default() -> Self {
        Self {
            material: NativeModelMaterial::Model,
            shade: NativeModelShade::Model,
            uv_shift: None,
            uv_shrink_ratio: 0.0,
            tint: 0xff_ffff,
            color: u32::MAX,
            hidden_faces: 0,
        }
    }
}

fn face_hidden(face: &BakedFace, hidden_faces: u8) -> bool {
    hidden_faces != 0
        && face
            .quad
            .cull
            .is_some_and(|dir| (hidden_faces & (1u8 << (dir as u8))) != 0)
}

fn overlay(face: &BakedFace, policy: NativeModelMaterial, translucent_color: bool) -> Option<u32> {
    use NativeModelMaterial as M;
    let base = match policy {
        M::Solid => gfx::TERRAIN_MODEL_SOLID_OVERLAY,
        M::Cutout => gfx::TERRAIN_MODEL_CUTOUT_OVERLAY,
        M::CutoutMipped => gfx::TERRAIN_MODEL_CUTOUT_MIPPED_OVERLAY,
        M::Model => match face.quad.render_type {
            Some(RenderType::Solid) if face.quad.material.force_translucent => {
                gfx::TERRAIN_MODEL_TRANSLUCENT_OVERLAY
            }
            Some(RenderType::Solid) => gfx::TERRAIN_MODEL_SOLID_OVERLAY,
            Some(RenderType::Cutout) => gfx::TERRAIN_MODEL_CUTOUT_OVERLAY,
            Some(RenderType::CutoutMipped) => gfx::TERRAIN_MODEL_CUTOUT_MIPPED_OVERLAY,
            Some(RenderType::Translucent) => gfx::TERRAIN_MODEL_TRANSLUCENT_OVERLAY,
            None if face.translucent || face.quad.material.force_translucent => {
                gfx::TERRAIN_MODEL_TRANSLUCENT_OVERLAY
            }
            None if !face.opaque => gfx::TERRAIN_MODEL_CUTOUT_OVERLAY,
            None => gfx::TERRAIN_MODEL_SOLID_OVERLAY,
            Some(RenderType::Unsupported | RenderType::Tripwire) => return None,
        },
    };
    Some(if translucent_color {
        gfx::TERRAIN_MODEL_TRANSLUCENT_OVERLAY
    } else {
        base
    })
}

/// A whole draw validates before its first vertex. No temporary geometry allocation, resource
/// scans, partial fallback or change to the ordinary native model helper.
pub fn draw_model(
    faces: &[BakedFace],
    pose: Mat4,
    light: u32,
    options: NativeModelRenderOptions<'_>,
    sprite: impl Fn(&str) -> Option<u32>,
    mut emit: impl FnMut(Vertex),
) -> bool {
    visit_model(faces, pose, light, options, &sprite, |_, _| {})
        && visit_model(faces, pose, light, options, &sprite, |_, vertex| {
            emit(vertex)
        })
}

/// One pass over the visible faces. Instance submission validates with this same pass before
/// committing any copies; emission alone is not transactional.
pub fn visit_model(
    faces: &[BakedFace],
    pose: Mat4,
    light: u32,
    options: NativeModelRenderOptions<'_>,
    sprite: &impl Fn(&str) -> Option<u32>,
    mut emit: impl FnMut(&BakedFace, Vertex),
) -> bool {
    if !pose.is_finite()
        || !options.uv_shrink_ratio.is_finite()
        || !(0.0..=1.0).contains(&options.uv_shrink_ratio)
    {
        return false;
    }
    let normal_pose = Mat3::from_mat4(pose).inverse().transpose();
    if !normal_pose.is_finite() {
        return false;
    }
    let shift = match options.uv_shift {
        Some(shift) => {
            if shift
                .scale
                .iter()
                .chain(&shift.offset)
                .any(|v| !v.is_finite())
            {
                return false;
            }
            let (Some(source), Some(target)) =
                (sprite(shift.source_sprite), sprite(shift.target_sprite))
            else {
                return false;
            };
            if source > u16::MAX.into() || target > u16::MAX.into() {
                return false;
            }
            if !faces
                .iter()
                .any(|face| same_sprite(&face.quad.material.sprite, shift.source_sprite))
            {
                return false;
            }
            Some((source, target, shift))
        }
        None => None,
    };
    let translucent_color = (options.color >> 24) < 0xff;
    let vertices = |face: &BakedFace| -> Option<[Vertex; 4]> {
        let quad = &face.quad;
        let overlay = overlay(face, options.material, translucent_color)?;
        let mut layer = sprite(&quad.material.sprite)?;
        if layer > u16::MAX.into() || layer != face.layer {
            return None;
        }
        let mut uv = quad.uv;
        if uv.iter().flatten().any(|v| !v.is_finite()) {
            return None;
        }
        if options.uv_shrink_ratio != 0.0 {
            let center = std::array::from_fn::<_, 2, _>(|i| {
                let min = uv.iter().map(|p| p[i]).fold(f32::INFINITY, f32::min);
                let max = uv.iter().map(|p| p[i]).fold(f32::NEG_INFINITY, f32::max);
                (min + min + max + max) / 4.0
            });
            for p in &mut uv {
                *p = std::array::from_fn(|i| p[i] + options.uv_shrink_ratio * (center[i] - p[i]));
            }
        }
        if let Some((_, target, shift)) = shift
            && same_sprite(&quad.material.sprite, shift.source_sprite)
        {
            layer = target;
            for p in &mut uv {
                *p = std::array::from_fn(|i| p[i] * shift.scale[i] + shift.offset[i]);
            }
        }
        let shaded = match options.shade {
            NativeModelShade::Model => quad.shade,
            NativeModelShade::Off => false,
            NativeModelShade::Entity => true,
        };
        let normal = if shaded {
            let p = quad.positions.map(Vec3::from_array);
            let n = (p[1] - p[0]).cross(p[2] - p[0]).normalize_or_zero();
            // Baked model normals are signed bytes before the instance's normal matrix.
            // Keep the transformed normal as floats; quantizing it again changes rotated faces.
            let n = n.map(|v| ((v * 127.0) as i8) as f32 / 127.0);
            (normal_pose * n).normalize_or_zero()
        } else {
            Vec3::ZERO
        };
        let normal_bits = normal.z.to_ne_bytes().map(|b| b as i8);
        let argb = quad.color.map_or(u32::MAX, |v| v as u32);
        let mut color = (argb & 0xff00_ff00) | (argb >> 16 & 0xff) | (argb & 0xff) << 16;
        if quad.tint_index >= 0 {
            let tint = options.tint;
            let rgb = (tint >> 16 & 0xff) | (tint & 0xff00) | (tint & 0xff) << 16;
            color = (color & 0xff00_0000)
                | ((color & 0xff) * (rgb & 0xff) / 255)
                | (((color >> 8 & 0xff) * (rgb >> 8 & 0xff) / 255) << 8)
                | (((color >> 16 & 0xff) * (rgb >> 16 & 0xff) / 255) << 16);
        }
        if options.color != u32::MAX {
            let c = options.color;
            let r = (c >> 16) & 0xff;
            let g = (c >> 8) & 0xff;
            let b = c & 0xff;
            let a = (c >> 24) & 0xff;
            color = ((color & 0xff) * r / 255)
                | (((color >> 8 & 0xff) * g / 255) << 8)
                | (((color >> 16 & 0xff) * b / 255) << 16)
                | (((color >> 24 & 0xff) * a / 255) << 24);
        }
        let light = (light & 0xff).max(u32::from(quad.light[1]) * 16)
            | ((light >> 8 & 0xff).max(u32::from(quad.light[0].max(quad.light_emission)) * 16)
                << 8);
        let positions = quad
            .positions
            .map(|p| pose.transform_point3(Vec3::from_array(p)));
        if positions.iter().any(|p| !p.is_finite()) || uv.iter().flatten().any(|v| !v.is_finite()) {
            return None;
        }
        Some(std::array::from_fn(|i| Vertex {
            pos: positions[i].to_array(),
            uv: uv[i],
            layer: overlay | layer << 16,
            color,
            light,
            normal: normal_bits,
            glint_uv: [normal.x, normal.y],
        }))
    };
    for face in faces
        .iter()
        .filter(|face| !face_hidden(face, options.hidden_faces))
    {
        let Some(quad) = vertices(face) else {
            return false;
        };
        for vertex in quad {
            emit(face, vertex);
        }
    }
    true
}

#[cfg(test)]
#[path = "terrain_model_tests.rs"]
mod tests;

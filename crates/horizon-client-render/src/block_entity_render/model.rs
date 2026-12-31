use super::*;

impl ModelPart {
    pub fn parse(v: &Value) -> Self {
        let mut pose = [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        if let Some(a) = v["pose"].as_array() {
            for (p, x) in pose.iter_mut().zip(a) {
                *p = x.as_f64().unwrap_or(0.0) as f32;
            }
        }
        let polygons = v["polygons"]
            .as_array()
            .map(|polys| {
                polys
                    .iter()
                    .filter_map(|poly| {
                        let verts = poly.as_array()?;
                        if verts.len() != 4 {
                            return None;
                        }
                        let mut out = [[0f32; 5]; 4];
                        for (o, vert) in out.iter_mut().zip(verts) {
                            for (c, x) in o.iter_mut().zip(vert.as_array()?) {
                                *c = x.as_f64().unwrap_or(0.0) as f32;
                            }
                        }
                        Some(out)
                    })
                    .collect()
            })
            .unwrap_or_default();
        let children = v["children"]
            .as_object()
            .map(|m| m.iter().map(|(k, c)| (k.clone(), Self::parse(c))).collect())
            .unwrap_or_default();
        Self {
            pose,
            polygons,
            children,
        }
    }
    pub fn child(&self, name: &str) -> Option<&ModelPart> {
        self.children
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, c)| c)
    }
}

/// Exact IEEE-754 components of `Vec3::new(0.2, 1.0, -0.7).normalize()`
/// (`self * self.length().recip()` in `glam`).
pub(super) const DIFFUSE_LIGHT_X: f32 = f32::from_bits(0x3e25_922c);
pub(super) const DIFFUSE_LIGHT_Y: f32 = f32::from_bits(0x3f4e_f6b7);
pub(super) const DIFFUSE_LIGHT_Z: f32 = f32::from_bits(0xbf10_dfe6);

pub(super) const DIFFUSE_LIGHTS_OVERWORLD: (Vec3, Vec3) = (
    Vec3::new(DIFFUSE_LIGHT_X, DIFFUSE_LIGHT_Y, DIFFUSE_LIGHT_Z),
    Vec3::new(-DIFFUSE_LIGHT_X, DIFFUSE_LIGHT_Y, -DIFFUSE_LIGHT_Z),
);

pub(super) const DIFFUSE_LIGHTS_NETHER: (Vec3, Vec3) = (
    Vec3::new(DIFFUSE_LIGHT_X, DIFFUSE_LIGHT_Y, DIFFUSE_LIGHT_Z),
    Vec3::new(-DIFFUSE_LIGHT_X, -DIFFUSE_LIGHT_Y, -DIFFUSE_LIGHT_Z),
);

#[inline]
pub(super) fn is_baked_lights(lights: (Vec3, Vec3)) -> bool {
    !(lights == DIFFUSE_LIGHTS_OVERWORLD || lights == DIFFUSE_LIGHTS_NETHER)
}

/// `Lighting` level light directions (overworld/end and nether).
#[inline]
pub fn diffuse_lights(nether: bool) -> (Vec3, Vec3) {
    if nether {
        DIFFUSE_LIGHTS_NETHER
    } else {
        DIFFUSE_LIGHTS_OVERWORLD
    }
}
/// `minecraft_mix_light`: 0.6 power, 0.4 ambient.
pub fn diffuse(normal: Vec3, lights: (Vec3, Vec3)) -> f32 {
    ((lights.0.dot(normal).max(0.0) + lights.1.dot(normal).max(0.0)) * 0.6 + 0.4).min(1.0)
}
/// Packed vertex light from the level's packed `sky << 4 | block` byte.
pub fn vertex_light(packed: u8) -> u32 {
    (u32::from(packed >> 4) * 16) | ((u32::from(packed & 15) * 16) << 8)
}
/// `ChestRenderer.xmasTextures`: `SpecialDates.isExtendedChristmas` (24 to 26
/// December in the local time zone), read once when the renderer is created.
/// Always false in this crate's unit tests, so they don't depend on the date.
pub(super) fn extended_christmas() -> bool {
    if cfg!(test) {
        return false;
    }
    use chrono::Datelike;
    static XMAS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *XMAS.get_or_init(|| {
        let now = chrono::Local::now();
        now.month() == 12 && (24..=26).contains(&now.day())
    })
}
pub(super) fn pack_color(rgb: u32, alpha: u32, brightness: f32) -> u32 {
    let c = |shift: u32| (((rgb >> shift) & 255) as f32 * brightness) as u32;
    alpha << 24 | c(0) << 16 | c(8) << 8 | c(16)
}
/// A world normal as `Vertex::normal` holds it: RGBA8_SNORM, `w` positive so
/// the entity shader and a shader pack both shade by it. Block-entity models
/// carry no normals of their own (vanilla computes each face's from its
/// polygon, then `minecraft_mix_light` uses it in the shader).
pub(super) fn pack_normal(normal: Vec3) -> [i8; 4] {
    // `(v.clamp(-1.0, 1.0) * 127.0).round() as i8` per component, without the
    // libm `round` call this runs on every polygon: for `|x| <= 127` the
    // truncating cast is exact and `a - i` is exact (Sterbenz), so testing
    // the fraction against 0.5 reproduces `round` (half away from zero,
    // NaN to 0) with plain SSE2 conversions.
    let c = |v: f32| -> i8 {
        let x = v.clamp(-1.0, 1.0) * 127.0;
        let a = x.abs();
        let i = a as i32;
        let rounded = i + i32::from(a - i as f32 >= 0.5);
        (if x < 0.0 { -rounded } else { rounded }) as i8
    };
    [c(normal.x), c(normal.y), c(normal.z), 127]
}

/// Everything a draw call needs besides the geometry.
#[derive(Clone, Copy)]
pub struct Paint {
    pub sprite: Rect,
    /// 0xRRGGBB multiplied with the texture (`-1` = white in vanilla).
    pub tint: u32,
    pub light: u32,
    pub lights: (Vec3, Vec3),
    /// The texture's OptiFine emissive overlay (`_e`): drawn again over it at full
    /// brightness, with the same shading.
    pub glow: Option<Rect>,
}
/// Full sky and block light, in [`vertex_light`]'s form.
pub(super) const FULL_BRIGHT: u32 = 240 | (240 << 8);
/// `ModelPart.render`: translate by pose/16, rotate ZYX, scale; children inherit.
/// `adjust` may change a part's pose by name (`setupAnim`); `skip` hides parts.
#[inline]
pub(super) fn part_transform(mut m: Mat4, p: [f32; 9]) -> Mat4 {
    if p[0] != 0.0 || p[1] != 0.0 || p[2] != 0.0 {
        m *= Mat4::from_translation(Vec3::new(p[0], p[1], p[2]) * (1.0 / 16.0));
    }
    if p[3] != 0.0 || p[4] != 0.0 || p[5] != 0.0 {
        m *= Mat4::from_quat(Quat::from_euler(glam::EulerRot::ZYX, p[5], p[4], p[3]));
    }
    if p[6] != 1.0 || p[7] != 1.0 || p[8] != 1.0 {
        m *= Mat4::from_scale(Vec3::new(p[6], p[7], p[8]));
    }
    m
}

pub fn draw_part(
    part: &ModelPart,
    name: &str,
    parent: Mat4,
    adjust: &dyn Fn(&str, &mut [f32; 9]),
    paint: Paint,
    out: &mut Vec<Vertex>,
) {
    // The colour is the tint alone when the caller shades by the level's
    // lights: the entity shader applies `minecraft_mix_light` from the
    // normal, as vanilla does, so a shader pack receives the unshaded
    // colour Iris gives it (a baked shade would be applied a second time
    // by the pack's lighting). Other lights (an item preview's
    // `Lighting.Entry`) are not the shader's to know, so those stay baked
    // into the colour, as before.
    let baked = is_baked_lights(paint.lights);
    draw_part_inner(part, name, parent, adjust, paint, baked, out);
}

pub(super) fn draw_part_inner(
    part: &ModelPart,
    name: &str,
    parent: Mat4,
    adjust: &dyn Fn(&str, &mut [f32; 9]),
    paint: Paint,
    baked: bool,
    out: &mut Vec<Vertex>,
) {
    let mut p = part.pose;
    adjust(name, &mut p);
    let m = part_transform(parent, p);
    if !part.polygons.is_empty() {
        let Paint {
            sprite: r,
            tint,
            light,
            lights,
            glow,
        } = paint;
        let unbaked_color = if baked { 0 } else { pack_color(tint, 255, 1.0) };
        let verts_per_poly = if glow.is_some() { 8 } else { 4 };
        out.reserve(part.polygons.len() * verts_per_poly);
        let du = r.u1 - r.u0;
        let dv = r.v1 - r.v0;
        for poly in &part.polygons {
            let pos = poly.map(|v| m.transform_point3(Vec3::new(v[0], v[1], v[2]) * (1.0 / 16.0)));
            let normal = (pos[1] - pos[0]).cross(pos[2] - pos[0]).normalize_or_zero();
            let normal = if normal == Vec3::ZERO {
                // Degenerate polygon: use the other diagonal.
                (pos[2] - pos[1])
                    .cross(pos[3] - pos[1])
                    .normalize_or(Vec3::Y)
            } else {
                normal
            };
            let (normal, color) = if baked {
                ([0; 4], pack_color(tint, 255, diffuse(normal, lights)))
            } else {
                (pack_normal(normal), unbaked_color)
            };
            for (v, position) in poly.iter().zip(pos) {
                out.push(Vertex {
                    normal,
                    pos: position.to_array(),
                    uv: [r.u0 + du * v[3], r.v0 + dv * v[4]],
                    layer: 0,
                    color,
                    light,
                    glint_uv: [0.0, 0.0],
                });
            }
            if let Some(g) = glow {
                let gdu = g.u1 - g.u0;
                let gdv = g.v1 - g.v0;
                for (v, position) in poly.iter().zip(pos) {
                    out.push(Vertex {
                        normal,
                        pos: position.to_array(),
                        uv: [g.u0 + gdu * v[3], g.v0 + gdv * v[4]],
                        layer: 0,
                        color,
                        light: FULL_BRIGHT,
                        glint_uv: [0.0, 0.0],
                    });
                }
            }
        }
    }
    for (child_name, child) in &part.children {
        draw_part_inner(child, child_name, m, adjust, paint, baked, out);
    }
}

#[derive(Clone, Copy)]
pub(super) struct TransformedQuad {
    pub(super) pos: [[f32; 3]; 4],
    pub(super) uv: [[f32; 2]; 4],
    pub(super) normal: [i8; 4],
    pub(super) brightness: f32,
}

pub(super) const EMPTY_TRANSFORMED_QUAD: TransformedQuad = TransformedQuad {
    pos: [[0.0; 3]; 4],
    uv: [[0.0; 2]; 4],
    normal: [0; 4],
    brightness: 1.0,
};

/// Stack-first transformed-quad buffer for single-pass waving banner flag layers.
/// Vanilla banner flags have 6 quads (inline, zero heap allocation); custom `.jem`
/// models with more quads spill cleanly into `overflow`.
pub(super) struct FlagQuads {
    pub(super) inline: [TransformedQuad; 8],
    pub(super) inline_len: usize,
    pub(super) overflow: Vec<TransformedQuad>,
}

impl FlagQuads {
    pub(super) fn new() -> Self {
        Self {
            inline: [EMPTY_TRANSFORMED_QUAD; 8],
            inline_len: 0,
            overflow: Vec::new(),
        }
    }
    #[inline]
    pub(super) fn push(&mut self, quad: TransformedQuad) {
        if self.inline_len < self.inline.len() {
            self.inline[self.inline_len] = quad;
            self.inline_len += 1;
        } else {
            self.overflow.push(quad);
        }
    }
    #[inline]
    pub(super) fn len(&self) -> usize {
        self.inline_len + self.overflow.len()
    }
    #[inline]
    pub(super) fn iter(&self) -> impl Iterator<Item = &TransformedQuad> {
        self.inline[..self.inline_len]
            .iter()
            .chain(self.overflow.iter())
    }
}

pub(super) fn collect_part_quads(
    part: &ModelPart,
    name: &str,
    parent: Mat4,
    adjust: &dyn Fn(&str, &mut [f32; 9]),
    lights: (Vec3, Vec3),
    baked: bool,
    out: &mut FlagQuads,
) {
    let mut p = part.pose;
    adjust(name, &mut p);
    let m = part_transform(parent, p);
    for poly in &part.polygons {
        let pos = poly.map(|v| m.transform_point3(Vec3::new(v[0], v[1], v[2]) * (1.0 / 16.0)));
        let normal = (pos[1] - pos[0]).cross(pos[2] - pos[0]).normalize_or_zero();
        let normal = if normal == Vec3::ZERO {
            // Degenerate polygon: use the other diagonal.
            (pos[2] - pos[1])
                .cross(pos[3] - pos[1])
                .normalize_or(Vec3::Y)
        } else {
            normal
        };
        let brightness = if baked { diffuse(normal, lights) } else { 1.0 };
        let normal = if baked { [0; 4] } else { pack_normal(normal) };
        out.push(TransformedQuad {
            pos: pos.map(|v| v.to_array()),
            uv: poly.map(|v| [v[3], v[4]]),
            normal,
            brightness,
        });
    }
    for (child_name, child) in &part.children {
        collect_part_quads(child, child_name, m, adjust, lights, baked, out);
    }
}

#[inline]
pub(super) fn emit_quad_verts(
    quad: &TransformedQuad,
    r: Rect,
    light: u32,
    color: u32,
    out: &mut Vec<Vertex>,
) {
    let du = r.u1 - r.u0;
    let dv = r.v1 - r.v0;
    for (pos, uv) in quad.pos.into_iter().zip(quad.uv) {
        out.push(Vertex {
            normal: quad.normal,
            pos,
            uv: [r.u0 + du * uv[0], r.v0 + dv * uv[1]],
            layer: 0,
            color,
            light,
            glint_uv: [0.0, 0.0],
        });
    }
}

pub(super) fn collect_flag_quads(
    flag: &ModelPart,
    transform: Mat4,
    wave: &dyn Fn(&str, &mut [f32; 9]),
    lights: (Vec3, Vec3),
    baked: bool,
) -> FlagQuads {
    let mut quads = FlagQuads::new();
    collect_part_quads(flag, "root", transform, wave, lights, baked, &mut quads);
    quads
}

pub(super) fn emit_flag_layer(quads: &FlagQuads, paint: Paint, baked: bool, out: &mut Vec<Vertex>) {
    let unbaked_color = if baked {
        0
    } else {
        pack_color(paint.tint, 255, 1.0)
    };
    let verts_per_quad = if paint.glow.is_some() { 8 } else { 4 };
    out.reserve(quads.len() * verts_per_quad);
    for quad in quads.iter() {
        let color = if baked {
            pack_color(paint.tint, 255, quad.brightness)
        } else {
            unbaked_color
        };
        emit_quad_verts(quad, paint.sprite, paint.light, color, out);
        if let Some(g) = paint.glow {
            emit_quad_verts(quad, g, FULL_BRIGHT, color, out);
        }
    }
}

/// `Direction.toYRot` for horizontal facings (south 0, west 90, north 180, east 270).
pub(super) fn y_rot(facing: &str) -> f32 {
    match facing {
        "west" => 90.0,
        "north" => 180.0,
        "east" => 270.0,
        _ => 0.0,
    }
}
pub(super) fn opposite(facing: &str) -> &'static str {
    match facing {
        "north" => "south",
        "south" => "north",
        "west" => "east",
        "east" => "west",
        "up" => "down",
        _ => "up",
    }
}
pub(super) fn clockwise(facing: &str) -> &'static str {
    match facing {
        "north" => "east",
        "east" => "south",
        "south" => "west",
        _ => "north",
    }
}
pub(super) fn step(facing: &str) -> [i32; 3] {
    match facing {
        "north" => [0, 0, -1],
        "south" => [0, 0, 1],
        "west" => [-1, 0, 0],
        "east" => [1, 0, 0],
        "up" => [0, 1, 0],
        _ => [0, -1, 0],
    }
}
/// `Direction.getRotation`.
pub(super) fn direction_rotation(facing: &str) -> Quat {
    let xyz = |x: f32, y: f32, z: f32| Quat::from_euler(glam::EulerRot::XYZ, x, y, z);
    match facing {
        "down" => Quat::from_rotation_x(PI),
        "north" => xyz(PI / 2.0, 0.0, PI),
        "south" => Quat::from_rotation_x(PI / 2.0),
        "west" => xyz(PI / 2.0, 0.0, PI / 2.0),
        "east" => xyz(PI / 2.0, 0.0, -PI / 2.0),
        _ => Quat::IDENTITY,
    }
}
pub(super) fn around(rotation: Mat4, pivot: Vec3) -> Mat4 {
    Mat4::from_translation(pivot) * rotation * Mat4::from_translation(-pivot)
}

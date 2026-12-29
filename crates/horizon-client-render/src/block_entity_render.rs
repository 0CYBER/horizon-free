//! Block-entity renderers (`BlockEntityRenderers`): chests (single, double,
//! trapped, ender, copper), shulker boxes, banners, skulls and heads, bells,
//! decorated pots, conduits, enchanting-table and lectern books and copper
//! golem statues, End portals and End gateways. Models are vanilla's baked `LayerDefinitions` layers
//! (`entity-models.json`); transforms, animation and textures follow each
//! vanilla renderer. Faces carry their tint and world normal: the entity
//! shader (and a shader pack) applies `minecraft_mix_light` from the normal, as
//! vanilla's does.
use crate::{
    Result,
    bidi::visual,
    block_entity_anim::{self, EnchantingBook},
    breaking::entity_geometry,
    distant_decorations::DistantDecorations,
    fast_hash::{FxHashMap, FxHasher},
    font::{Font, Glyph},
    gfx::{BannerDraws, mark_oit},
    hud::Rect,
    mesher::{CULL_BACK, Vertex, cull_back},
    models::load_visibility,
    signs::{self, SignData, SignText},
    text::{Style, Text},
    world::World,
};
use glam::{DVec3, Mat4, Quat, Vec3};
use horizon_assets::resource_source::{ResourceRoot, ResourceSource};
use horizon_core::geometry::{
    Direction,
    trig::{self, Mth},
};
use horizon_world::{
    block_render::FaceVisibility,
    registry::{BlockRegistry, BlockStateId},
};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    f32::consts::PI,
    hash::{Hash, Hasher},
    sync::{
        Arc, Mutex, PoisonError, RwLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

/// One baked `ModelPart`: initial pose, textured polygons (pixel units,
/// normalized UVs) and named children.
#[derive(Clone, Debug, Default)]
pub struct ModelPart {
    /// x, y, z, xRot, yRot, zRot, xScale, yScale, zScale.
    pub pose: [f32; 9],
    pub polygons: Vec<[[f32; 5]; 4]>,
    pub children: Vec<(String, ModelPart)>,
}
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
const DIFFUSE_LIGHT_X: f32 = f32::from_bits(0x3e25_922c);
const DIFFUSE_LIGHT_Y: f32 = f32::from_bits(0x3f4e_f6b7);
const DIFFUSE_LIGHT_Z: f32 = f32::from_bits(0xbf10_dfe6);

const DIFFUSE_LIGHTS_OVERWORLD: (Vec3, Vec3) = (
    Vec3::new(DIFFUSE_LIGHT_X, DIFFUSE_LIGHT_Y, DIFFUSE_LIGHT_Z),
    Vec3::new(-DIFFUSE_LIGHT_X, DIFFUSE_LIGHT_Y, -DIFFUSE_LIGHT_Z),
);

const DIFFUSE_LIGHTS_NETHER: (Vec3, Vec3) = (
    Vec3::new(DIFFUSE_LIGHT_X, DIFFUSE_LIGHT_Y, DIFFUSE_LIGHT_Z),
    Vec3::new(-DIFFUSE_LIGHT_X, -DIFFUSE_LIGHT_Y, -DIFFUSE_LIGHT_Z),
);

#[inline]
fn is_baked_lights(lights: (Vec3, Vec3)) -> bool {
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
fn extended_christmas() -> bool {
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
fn pack_color(rgb: u32, alpha: u32, brightness: f32) -> u32 {
    let c = |shift: u32| (((rgb >> shift) & 255) as f32 * brightness) as u32;
    alpha << 24 | c(0) << 16 | c(8) << 8 | c(16)
}
/// A world normal as `Vertex::normal` holds it: RGBA8_SNORM, `w` positive so
/// the entity shader and a shader pack both shade by it. Block-entity models
/// carry no normals of their own (vanilla computes each face's from its
/// polygon, then `minecraft_mix_light` uses it in the shader).
fn pack_normal(normal: Vec3) -> [i8; 4] {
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
const FULL_BRIGHT: u32 = 240 | (240 << 8);
/// `ModelPart.render`: translate by pose/16, rotate ZYX, scale; children inherit.
/// `adjust` may change a part's pose by name (`setupAnim`); `skip` hides parts.
#[inline]
fn part_transform(mut m: Mat4, p: [f32; 9]) -> Mat4 {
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

fn draw_part_inner(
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
struct TransformedQuad {
    pos: [[f32; 3]; 4],
    uv: [[f32; 2]; 4],
    normal: [i8; 4],
    brightness: f32,
}

const EMPTY_TRANSFORMED_QUAD: TransformedQuad = TransformedQuad {
    pos: [[0.0; 3]; 4],
    uv: [[0.0; 2]; 4],
    normal: [0; 4],
    brightness: 1.0,
};

/// Stack-first transformed-quad buffer for single-pass waving banner flag layers.
/// Vanilla banner flags have 6 quads (inline, zero heap allocation); custom `.jem`
/// models with more quads spill cleanly into `overflow`.
struct FlagQuads {
    inline: [TransformedQuad; 8],
    inline_len: usize,
    overflow: Vec<TransformedQuad>,
}

impl FlagQuads {
    fn new() -> Self {
        Self {
            inline: [EMPTY_TRANSFORMED_QUAD; 8],
            inline_len: 0,
            overflow: Vec::new(),
        }
    }
    #[inline]
    fn push(&mut self, quad: TransformedQuad) {
        if self.inline_len < self.inline.len() {
            self.inline[self.inline_len] = quad;
            self.inline_len += 1;
        } else {
            self.overflow.push(quad);
        }
    }
    #[inline]
    fn len(&self) -> usize {
        self.inline_len + self.overflow.len()
    }
    #[inline]
    fn iter(&self) -> impl Iterator<Item = &TransformedQuad> {
        self.inline[..self.inline_len]
            .iter()
            .chain(self.overflow.iter())
    }
}

fn collect_part_quads(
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
fn emit_quad_verts(quad: &TransformedQuad, r: Rect, light: u32, color: u32, out: &mut Vec<Vertex>) {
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

fn collect_flag_quads(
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

fn emit_flag_layer(quads: &FlagQuads, paint: Paint, baked: bool, out: &mut Vec<Vertex>) {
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
fn y_rot(facing: &str) -> f32 {
    match facing {
        "west" => 90.0,
        "north" => 180.0,
        "east" => 270.0,
        _ => 0.0,
    }
}
fn opposite(facing: &str) -> &'static str {
    match facing {
        "north" => "south",
        "south" => "north",
        "west" => "east",
        "east" => "west",
        "up" => "down",
        _ => "up",
    }
}
fn clockwise(facing: &str) -> &'static str {
    match facing {
        "north" => "east",
        "east" => "south",
        "south" => "west",
        _ => "north",
    }
}
fn step(facing: &str) -> [i32; 3] {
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
fn direction_rotation(facing: &str) -> Quat {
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
fn around(rotation: Mat4, pivot: Vec3) -> Mat4 {
    Mat4::from_translation(pivot) * rotation * Mat4::from_translation(-pivot)
}

/// `DyeColor` names and texture diffuse colours, by id.
pub const DYES: [(&str, u32); 16] = [
    ("white", 0xF9FFFE),
    ("orange", 0xF9801D),
    ("magenta", 0xC74EBD),
    ("light_blue", 0x3AB3DA),
    ("yellow", 0xFED83D),
    ("lime", 0x80C71F),
    ("pink", 0xF38BAA),
    ("gray", 0x474F52),
    ("light_gray", 0x9D9D97),
    ("cyan", 0x169C9C),
    ("purple", 0x8932B8),
    ("blue", 0x3C44AA),
    ("brown", 0x835432),
    ("green", 0x5E7C16),
    ("red", 0xB02E26),
    ("black", 0x1D1D21),
];
fn dye_prefix(name: &str) -> Option<(usize, &str)> {
    // Longest names first; this is the same stable order as sorting DYES by
    // descending prefix length, without a Vec allocation or comparison sort.
    const ORDER: [usize; 16] = [3, 8, 2, 1, 4, 10, 0, 12, 13, 15, 5, 6, 7, 9, 11, 14];
    ORDER.into_iter().find_map(|i| {
        name.strip_prefix(DYES[i].0)
            .and_then(|rest| rest.strip_prefix('_'))
            .map(|rest| (i, rest))
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChestPart {
    Single,
    Left,
    Right,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SkullType {
    Skeleton,
    WitherSkeleton,
    Zombie,
    Creeper,
    Dragon,
    Piglin,
    Player,
}
/// What every block state renders as, a row per distinct kind: nearly every
/// state is [`Kind::None`], so a `Kind` (a few dozen bytes) per state was a
/// table of mostly nothing.
#[derive(Default)]
struct Kinds {
    /// Row 0 is `Kind::None` once there is any state.
    rows: Vec<Kind>,
    index: Vec<u32>,
}
impl Kinds {
    fn len(&self) -> usize {
        self.index.len()
    }
    fn get(&self, state: usize) -> Option<&Kind> {
        Some(&self.rows[*self.index.get(state)? as usize])
    }
    fn set(&mut self, state: usize, kind: Kind) {
        if matches!(kind, Kind::None) {
            self.index[state] = 0;
        } else {
            self.rows.push(kind);
            self.index[state] = (self.rows.len() - 1) as u32;
        }
    }
}
impl FromIterator<Kind> for Kinds {
    fn from_iter<I: IntoIterator<Item = Kind>>(kinds: I) -> Self {
        let mut table = Kinds {
            rows: vec![Kind::None],
            index: Vec::new(),
        };
        for kind in kinds {
            if matches!(kind, Kind::None) {
                table.index.push(0);
            } else {
                table.rows.push(kind);
                table.index.push((table.rows.len() - 1) as u32);
            }
        }
        table.rows.shrink_to_fit();
        table
    }
}
impl From<Vec<Kind>> for Kinds {
    fn from(kinds: Vec<Kind>) -> Self {
        kinds.into_iter().collect()
    }
}
#[derive(Clone, Debug)]
enum Kind {
    None,
    Chest {
        /// The block (`neighbourState.is(state.getBlock())`).
        block: String,
        texture: &'static str,
        part: ChestPart,
        y_rot: f32,
        double_with: Option<[i32; 3]>,
    },
    Shulker {
        texture: String,
        facing: &'static str,
    },
    Banner {
        color: u32,
        wall: bool,
        angle: f32,
    },
    Skull {
        kind: SkullType,
        wall: Option<&'static str>,
        segment: u8,
        powered: bool,
    },
    Bell,
    DecoratedPot {
        y_rot: f32,
    },
    Conduit,
    EnchantingTable,
    Lectern {
        y_rot: f32,
    },
    CopperGolem {
        texture: &'static str,
        pose: &'static str,
        facing: &'static str,
    },
    /// `TheEndPortalRenderer`: the top and bottom faces of a 6/16-tall slab.
    EndPortal,
    /// `TheEndGatewayRenderer`: the visible faces of the cube and the beam.
    EndGateway {
        state: u32,
    },
    /// Sign text (`StandingSignRenderer` / `HangingSignRenderer`); the boards are block models.
    Sign {
        hanging: bool,
        wall: bool,
        angle: f32,
    },
}
fn intern(facing: &str) -> &'static str {
    match facing {
        "north" => "north",
        "south" => "south",
        "west" => "west",
        "east" => "east",
        "up" => "up",
        _ => "down",
    }
}
/// A sign's way of standing: a wall sign faces away from its wall, another
/// turns by its rotation segment.
fn sign(hanging: bool, wall: bool, prop: &dyn Fn(&str) -> Option<String>) -> Kind {
    let angle = if wall {
        y_rot(intern(&prop("facing").unwrap_or_default()))
    } else {
        prop("rotation")
            .and_then(|r| r.parse::<f32>().ok())
            .unwrap_or(0.0)
            * 22.5
    };
    Kind::Sign {
        hanging,
        wall,
        angle,
    }
}
fn classify(name: &str, prop: &dyn Fn(&str) -> Option<String>) -> Kind {
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    let facing = || intern(&prop("facing").unwrap_or_default());
    let chest = |texture: &'static str, left: &'static str, right: &'static str| {
        let facing = facing();
        let part = match prop("type").as_deref() {
            Some("left") => ChestPart::Left,
            Some("right") => ChestPart::Right,
            _ => ChestPart::Single,
        };
        // ChestBlock.getConnectedDirection: left connects clockwise, right counter-clockwise.
        let other = match part {
            ChestPart::Single => None,
            ChestPart::Left => Some(step(clockwise(facing))),
            ChestPart::Right => Some(step(opposite(clockwise(facing)))),
        };
        Kind::Chest {
            block: name.to_owned(),
            texture: match part {
                ChestPart::Single => texture,
                ChestPart::Left => left,
                ChestPart::Right => right,
            },
            part,
            y_rot: y_rot(facing),
            double_with: other,
        }
    };
    if let Some(hanging) = signs::sign_kind(name) {
        return sign(hanging, name.contains("_wall_"), prop);
    }
    let unwaxed = name.strip_prefix("waxed_").unwrap_or(name);
    match unwaxed {
        "chest" => {
            return chest(
                "entity/chest/normal",
                "entity/chest/normal_left",
                "entity/chest/normal_right",
            );
        }
        "trapped_chest" => {
            return chest(
                "entity/chest/trapped",
                "entity/chest/trapped_left",
                "entity/chest/trapped_right",
            );
        }
        "ender_chest" => {
            return chest(
                "entity/chest/ender",
                "entity/chest/ender",
                "entity/chest/ender",
            );
        }
        "copper_chest" => {
            return chest(
                "entity/chest/copper",
                "entity/chest/copper_left",
                "entity/chest/copper_right",
            );
        }
        "exposed_copper_chest" => {
            return chest(
                "entity/chest/copper_exposed",
                "entity/chest/copper_exposed_left",
                "entity/chest/copper_exposed_right",
            );
        }
        "weathered_copper_chest" => {
            return chest(
                "entity/chest/copper_weathered",
                "entity/chest/copper_weathered_left",
                "entity/chest/copper_weathered_right",
            );
        }
        "oxidized_copper_chest" => {
            return chest(
                "entity/chest/copper_oxidized",
                "entity/chest/copper_oxidized_left",
                "entity/chest/copper_oxidized_right",
            );
        }
        "shulker_box" => {
            return Kind::Shulker {
                texture: "entity/shulker/shulker".into(),
                facing: facing(),
            };
        }
        "bell" => return Kind::Bell,
        "decorated_pot" => {
            return Kind::DecoratedPot {
                y_rot: y_rot(facing()),
            };
        }
        "conduit" => return Kind::Conduit,
        "end_portal" => return Kind::EndPortal,
        "end_gateway" => return Kind::EndGateway { state: 0 },
        "enchanting_table" => return Kind::EnchantingTable,
        "lectern" => {
            return if prop("has_book").as_deref() == Some("true") {
                Kind::Lectern {
                    y_rot: y_rot(clockwise(facing())),
                }
            } else {
                Kind::None
            };
        }
        _ => {}
    }
    for (prefix, texture) in [
        ("copper_golem_statue", "entity/copper_golem/copper_golem"),
        (
            "exposed_copper_golem_statue",
            "entity/copper_golem/copper_golem_exposed",
        ),
        (
            "weathered_copper_golem_statue",
            "entity/copper_golem/copper_golem_weathered",
        ),
        (
            "oxidized_copper_golem_statue",
            "entity/copper_golem/copper_golem_oxidized",
        ),
    ] {
        if unwaxed == prefix {
            let pose = match prop("copper_golem_pose").as_deref() {
                Some("running") => "running",
                Some("sitting") => "sitting",
                Some("star") => "star",
                _ => "standing",
            };
            return Kind::CopperGolem {
                texture,
                pose,
                facing: facing(),
            };
        }
    }
    let powered = || prop("powered").is_some_and(|p| p == "true");
    let skull = |base: &str| -> Option<SkullType> {
        Some(match base {
            "skeleton_skull" => SkullType::Skeleton,
            "wither_skeleton_skull" => SkullType::WitherSkeleton,
            "zombie_head" => SkullType::Zombie,
            "creeper_head" => SkullType::Creeper,
            "dragon_head" => SkullType::Dragon,
            "piglin_head" => SkullType::Piglin,
            "player_head" => SkullType::Player,
            _ => return None,
        })
    };
    if let Some(kind) = skull(name) {
        let segment = prop("rotation").and_then(|r| r.parse().ok()).unwrap_or(0);
        return Kind::Skull {
            kind,
            wall: None,
            segment,
            powered: powered(),
        };
    }
    if name.contains("_wall_")
        && let Some(kind) = skull(&name.replace("_wall_", "_"))
    {
        return Kind::Skull {
            kind,
            wall: Some(facing()),
            segment: 0,
            powered: powered(),
        };
    }
    if let Some((dye, rest)) = dye_prefix(name) {
        match rest {
            "shulker_box" => {
                return Kind::Shulker {
                    texture: format!("entity/shulker/shulker_{}", DYES[dye].0),
                    facing: facing(),
                };
            }
            "banner" => {
                let segment: f32 = prop("rotation").and_then(|r| r.parse().ok()).unwrap_or(0.0);
                return Kind::Banner {
                    color: crate::pack_palette::diffuse(dye),
                    wall: false,
                    angle: segment * 22.5,
                };
            }
            "wall_banner" => {
                return Kind::Banner {
                    color: crate::pack_palette::diffuse(dye),
                    wall: true,
                    angle: y_rot(facing()),
                };
            }
            _ => {}
        }
    }
    Kind::None
}

/// `BookModel.setupAnim` for `BookModel.State(openness, pageFlip1, pageFlip2)`.
fn book_pose(openness: f32, flip1: f32, flip2: f32) -> impl Fn(&str, &mut [f32; 9]) {
    move |name, p| match name {
        "left_lid" => p[4] = PI + openness,
        "right_lid" => p[4] = -openness,
        "left_pages" => {
            p[4] = openness;
            p[0] = openness.msin();
        }
        "right_pages" => {
            p[4] = -openness;
            p[0] = openness.msin();
        }
        "flip_page1" => {
            p[4] = openness - openness * 2.0 * flip1;
            p[0] = openness.msin();
        }
        "flip_page2" => {
            p[4] = openness - openness * 2.0 * flip2;
            p[0] = openness.msin();
        }
        _ => {}
    }
}
fn frac(x: f32) -> f32 {
    x - x.floor()
}

/// `StringSplitter.findLineBreak`: first line, with styled advances.
fn first_line(line: Text, max_width: f32, advance: impl Fn(char, &Style) -> f32) -> Text {
    let parts = line.spans.iter().map(|s| (&s.style, s.text.chars()));
    match Font::line_break(parts, max_width.max(1.0), advance) {
        Some((at, _)) => line.slice(0, at),
        None => line,
    }
}

/// `AbstractSignRenderer.isOutlineVisible`: a first-person camera looking through a
/// spyglass outlines the text, else the camera is within 16 blocks of its centre.
fn sign_text_near(scene: &Scene, pos: [i32; 3]) -> bool {
    let centre = DVec3::new(f64::from(pos[0]), f64::from(pos[1]), f64::from(pos[2])) + 0.5;
    scene.spyglass_outline || centre.distance_squared(scene.camera) < 256.0
}

/// Only key the cache by distance for text whose outline can change. Glowing
/// text is always outlined if its dye colour resolves to black after pack overrides.
fn sign_outline_near(scene: &Scene, pos: [i32; 3], data: &SignData) -> bool {
    let varies = |side: &SignText| side.glowing && side.text_color() != 0 && !side.is_empty();
    (varies(&data.front) || varies(&data.back)) && sign_text_near(scene, pos)
}

fn sign_source(scene: &Scene, pos: [i32; 3]) -> Option<Box<SignSource>> {
    (scene.sign)(pos).map(|data| {
        Box::new(SignSource {
            data: data.clone(),
            revision: scene.sign_revision,
            glyphs: scene.glyphs,
        })
    })
}

/// `AbstractSignRenderer.submitSignText`: four centred lines, glowing text
/// full-bright with an 8x outline in the dark colour. The font colours each
/// glyph by its style (`Font.StringRenderOutput`): a line's own colour wins,
/// else the sign's. Keep style boundaries for glyphs and decoration effects.
fn sign_text_calls(
    scene: &Scene,
    data: &SignData,
    text: &SignText,
    m: Mat4,
    packed: u8,
    near: bool,
) -> Vec<TextCall> {
    let line_height = data.line_height();
    let midpoint = (4.0 * line_height / 2.0).floor();
    let dark = 0xFF00_0000 | text.dark_color();
    let (color, outline, light, tier) = if text.glowing {
        let c = text.text_color();
        (
            0xFF00_0000 | c,
            if c == 0 || near { dark } else { 0 },
            240 | 240 << 8,
            crate::mesher::LOW,
        )
    } else {
        (dark, 0, vertex_light(packed), 0)
    };
    // GUI and world programs can be enabled independently. Clip and centre
    // with the same provider as draw_text, without baking the clipped tail.
    let paged = scene.font.is_some_and(Font::world_text_pages);
    let advance = |c: char, style: &Style| {
        let g = match scene.font {
            Some(font) if paged => font
                .page_metric(c, style)
                .unwrap_or_else(|| font.glyph_styled(c, style)),
            Some(font) => font.glyph_styled(c, style),
            None => (scene.glyph)(c),
        };
        g.advance + if style.is_bold() { g.offset } else { 0.0 }
    };
    let mut calls: Vec<TextCall> = Vec::with_capacity(text.lines.len());
    for i in 0..text.lines.len() {
        // The line that fits, in the order it is drawn (getVisualOrder).
        let line = first_line(text.line_text(i), data.max_line_width(), advance);
        let shown = line.resolved();
        let shown = visual(&shown);
        let width = shown
            .chars()
            .map(|(c, s)| advance(c, s))
            .sum::<f32>()
            .ceil();
        let x = -((width as i32) / 2) as f32;
        let y = i as f32 * line_height - midpoint;
        let first = calls.len();
        let mut pen = 0.0;
        for span in shown.spans.iter().filter(|s| !s.text.is_empty()) {
            let run = span
                .style
                .color
                .map_or(color, |rgb| 0xFF00_0000 | (rgb & 0xFF_FFFF));
            calls.push(TextCall {
                matrix: m,
                x: x + pen,
                y,
                text: span.text.clone(),
                style: span.style.clone(),
                color: run,
                outline,
                light,
                tier,
            });
            pen += span
                .text
                .chars()
                .map(|c| advance(c, &span.style))
                .sum::<f32>();
        }
        if calls.len() == first {
            // A line with no text is still a call, of no glyphs.
            calls.push(TextCall {
                matrix: m,
                x,
                y,
                text: String::new(),
                style: Style::default(),
                color,
                outline,
                light,
                tier,
            });
        }
    }
    calls
}

fn sign_text_animated(data: &SignData) -> bool {
    [&data.front, &data.back].into_iter().any(|side| {
        (0..side.lines.len()).any(|i| {
            // Without a saved component, line_text starts with the default
            // style. Only legacy formatting can then obfuscate a glyph.
            if side.saved[i].is_none() && !side.lines[i].contains('§') {
                return false;
            }
            side.line_text(i)
                .resolved()
                .chars()
                .any(|(c, s)| c != ' ' && s.obfuscated == Some(true))
        })
    })
}

/// How far the text of an outlined call sits in front of its outline, in
/// text units (`Font.DisplayMode.POLYGON_OFFSET`, see `draw_text`).
pub const TEXT_OVER_OUTLINE: f32 = 0.05;

/// Above the tier, material and ray bits. The shared-atlas path keeps its original
/// geometry, but a shader pack needs the fill's depth mode within the block span.
pub(crate) const SIGN_OFFSET: u32 = 1 << 30;

/// `TextFeatureRenderer.renderText`: NORMAL outline, POLYGON_OFFSET fill.
fn draw_text(scene: &Scene, call: &TextCall, out: &mut Vec<Vertex>) {
    let paged = scene.font.is_some_and(Font::world_text_pages);
    let glyph = |c| {
        let Some(font) = scene.font else {
            return ((scene.glyph)(c), None);
        };
        let (mut g, page) = if call.style.obfuscated == Some(true) && c != ' ' {
            let source = if paged {
                font.page_metric(c, &call.style)
            } else {
                None
            };
            let advance = source
                .unwrap_or_else(|| font.glyph_styled(c, &call.style))
                .advance;
            font.obfuscated_glyphs(&call.style, advance, paged)
        } else {
            let page = if paged {
                font.page_glyph(c, &call.style)
            } else {
                None
            };
            (font.glyph_styled(c, &call.style), page)
        };
        if g.rect.is_none() && page.is_some_and(|p| p.glyph.rect.is_some()) {
            g.rect = font.native_missing_rect();
        }
        (g, page)
    };
    let white = scene
        .font
        .map(|font| (font.white(), if paged { font.page_white() } else { None }));
    emit_text(&glyph, white, &call.run(), true, out);
}

/// A native mod's block entity draws its text in the shared atlas (`native_draw_text`).
pub fn push_text(
    glyph: &dyn Fn(char) -> Glyph,
    white: Option<Rect>,
    call: &TextRun<'_>,
    out: &mut Vec<Vertex>,
) {
    emit_text(
        &|c| (glyph(c), None),
        white.map(|r| (r, None)),
        call,
        false,
        out,
    );
}

/// `BakedSheetGlyph.renderChar` / `Font.PreparedTextBuilder.accept` / `Font.prepare8xTextOutline`:
/// glyph quads in the call's plane, one unit per font pixel, y down. Signs retain the
/// native UVs alongside the font-page UVs for a shader pack or a refused variant.
fn emit_text(
    glyph: &dyn Fn(char) -> (Glyph, Option<crate::font::PageGlyph>),
    white: Option<(Rect, Option<crate::font::PageGlyph>)>,
    call: &TextRun<'_>,
    sign: bool,
    out: &mut Vec<Vertex>,
) {
    let bold = call.style.is_bold();
    let mut quad = |corners: [(f32, f32); 4],
                    (cell, page): (Rect, Option<crate::font::PageGlyph>),
                    z: f32,
                    argb: u32,
                    outline: bool| {
        let uvs = |r: Rect| [[r.u0, r.v1], [r.u1, r.v1], [r.u1, r.v0], [r.u0, r.v0]];
        let color = 0xFF00_0000 | (argb & 255) << 16 | (argb >> 8 & 255) << 8 | (argb >> 16 & 255);
        let mut layer = u32::from(call.tier) << 16;
        if page.is_some() {
            layer |= if outline {
                crate::gfx::WORLD_TEXT_OVERLAY
            } else {
                crate::gfx::WORLD_TEXT_POLYGON_OFFSET_OVERLAY
            };
        } else if sign && !outline {
            layer |= SIGN_OFFSET;
        }
        for (i, ((x, y), uv)) in corners.into_iter().zip(uvs(cell)).enumerate() {
            let pos = call.matrix.transform_point3(Vec3::new(x, y, z)).to_array();
            let mut vertex = crate::hud::HudVertex {
                pos: [x, y],
                uv,
                color,
                depth: z,
                glint_uv: [0.0; 2],
                cit_tint: u32::MAX,
                text: 0,
            };
            if let Some(page) = page
                && let Some(rect) = page.glyph.rect
            {
                vertex.glint_uv = uvs(rect)[i];
                vertex.set_font_page(page.page);
            }
            out.push(vertex.world_text_vertex(pos, layer, call.light));
        }
    };
    let mut emit = |dx: f32, dy: f32, z: f32, argb: u32, outline: bool| {
        let mut pen = call.x;
        for (i, ch) in call.text.chars().enumerate() {
            let (native, page) = glyph(ch);
            let g = page.map_or(native, |p| p.glyph);
            let x = pen + dx * g.offset;
            let y = call.y + dy * g.offset;
            let advance = g.advance + if bold { g.offset } else { 0.0 };
            if let Some(cell) = native.rect.filter(|_| g.rect.is_some()) {
                let thick = if bold { 0.1 } else { 0.0 };
                let shear = |v| {
                    if call.style.is_italic() {
                        1.0 - 0.25 * v
                    } else {
                        0.0
                    }
                };
                for copy in 0..=usize::from(bold) {
                    let x0 = x + copy as f32 * g.offset + g.left - thick;
                    let x1 = x + copy as f32 * g.offset + g.right + thick;
                    let top = y + g.top - thick;
                    let bottom = y + g.bottom + thick;
                    quad(
                        [
                            (x0 + shear(g.bottom), bottom),
                            (x1 + shear(g.bottom), bottom),
                            (x1 + shear(g.top), top),
                            (x0 + shear(g.top), top),
                        ],
                        (cell, page),
                        z + copy as f32 * 0.001,
                        argb,
                        outline,
                    );
                }
            }
            // `Font.prepare8xTextOutline` discards effects: only the front
            // text gets underline/strikethrough, including over spaces.
            if !outline && let Some(white) = white {
                let x0 = if i == 0 { x - 1.0 } else { x };
                for (enabled, top) in [
                    (call.style.strikethrough, 3.5),
                    (call.style.underlined, 8.0),
                ] {
                    if enabled == Some(true) {
                        quad(
                            [
                                (x0, y + top + 1.0),
                                (x + advance, y + top + 1.0),
                                (x + advance, y + top),
                                (x0, y + top),
                            ],
                            white,
                            z + 0.01,
                            argb,
                            false,
                        );
                    }
                }
            }
            pen += advance;
        }
    };
    if call.outline != 0 {
        for dx in -1..=1 {
            for dy in -1..=1 {
                if dx != 0 || dy != 0 {
                    emit(dx as f32, dy as f32, 0.0, call.outline, true);
                }
            }
        }
    }
    emit(
        0.0,
        0.0,
        if call.outline != 0 {
            TEXT_OVER_OUTLINE
        } else {
            0.0
        },
        call.color,
        false,
    );
}

/// Which block-entity animation slice [`Scene::anim`] is queried for, so callers
/// avoid `world.block()` and lookups across unrelated animation maps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnimKind {
    Shulker,
    Bell,
    DecoratedPot,
    Skull,
    Gateway,
    Conduit,
    Book,
}

/// Block-entity fields the level ticks, at one position (vanilla's own field
/// values; extraction to render state happens here as in each renderer).
#[derive(Clone, Debug, Default)]
pub struct BlockAnim {
    /// `ShulkerBoxBlockEntity` progress and progressOld.
    pub shulker: (f32, f32),
    /// `BellBlockEntity.ticks` and the click direction while `shaking`.
    pub bell_ticks: i32,
    pub bell_shake: Option<&'static str>,
    /// `ConduitBlockEntity` tickCount, isActive, isHunting and activeRotation.
    pub conduit: (i32, bool, bool, f32),
    /// `SkullBlockEntity` isAnimating and animationTickCount.
    pub skull: (bool, i32),
    /// `DecoratedPotBlockEntity` decorations as item ids: back, left, right, front.
    pub sherds: [Option<String>; 4],
    /// `DecoratedPotRenderState` wobble style (positive) and progress.
    pub wobble: Option<(bool, f32)>,
    /// `EnchantingTableBlockEntity` book fields.
    pub book: EnchantingBook,
    /// `TheEndGatewayBlockEntity` age and teleportCooldown.
    pub gateway: (i64, i32),
}

/// One `submitText` call (`AbstractSignRenderer.submitSignText`).
#[derive(Clone, Debug, PartialEq)]
pub struct TextCall {
    pub matrix: Mat4,
    pub x: f32,
    pub y: f32,
    pub text: String,
    pub style: Style,
    /// ARGB.
    pub color: u32,
    /// ARGB outline colour, 0 for none.
    pub outline: u32,
    /// Horizon packed light (sky*16 | block*16 << 8).
    pub light: u32,
    /// HDR emission tier of its glyphs (`mesher::hdr_tier`), 0 for none: glowing sign text
    /// shines in HDR output and in shader packs (`horizonTier`), as full-bright text does in SDR.
    pub tier: u8,
}
impl TextCall {
    /// The call as [`push_text`] reads it.
    pub fn run(&self) -> TextRun<'_> {
        TextRun {
            matrix: self.matrix,
            x: self.x,
            y: self.y,
            text: &self.text,
            style: &self.style,
            color: self.color,
            outline: self.outline,
            light: self.light,
            tier: self.tier,
        }
    }
}

/// A line of text [`push_text`] lays out, borrowing its text: a [`TextCall`]'s, or one a mod
/// draws each frame, which then allocates nothing.
#[derive(Clone, Copy, Debug)]
pub struct TextRun<'a> {
    pub matrix: Mat4,
    pub x: f32,
    pub y: f32,
    pub text: &'a str,
    pub style: &'a Style,
    /// ARGB.
    pub color: u32,
    /// ARGB outline colour, 0 for none.
    pub outline: u32,
    /// Horizon packed light (sky*16 | block*16 << 8).
    pub light: u32,
    /// HDR glyph emission tier, 0 for none.
    pub tier: u8,
}

/// The game can wrap a live block entity's draw. Selected states must stay
/// in the frame stream, even if the stock model would normally be instanced.
pub trait Submission {
    /// One byte per state. Any nonzero value selects the state. The same
    /// allocation lives through all frames using the same routing table.
    fn states(&self) -> &Arc<[u8]>;

    /// Whether a breaking overlay still has its stock model under it.
    fn draws_crack(&self, pos: [i32; 3]) -> bool;

    /// Draw instead of, or around, this renderer. The callback draws just
    /// the stock geometry at its place in the frame's vertex stream.
    fn submit(
        &self,
        pos: [i32; 3],
        state: u32,
        out: &mut Vec<Vertex>,
        stock: &dyn Fn(&mut Vec<Vertex>),
    );
}

/// Inputs from the game for one frame of block-entity rendering.
pub struct Scene<'a> {
    pub camera: DVec3,
    /// `isScoping` in first person: glowing sign text is outlined at any distance.
    pub spyglass_outline: bool,
    /// `Camera.rotation` (conduit eyes face the camera).
    pub orientation: Quat,
    /// Ticked block-entity state for a known block-entity kind at a position.
    pub anim: &'a dyn Fn([i32; 3], AnimKind) -> BlockAnim,
    /// When set, sign text is recorded here as text calls instead of drawn.
    pub texts: Option<&'a std::cell::RefCell<Vec<TextCall>>>,
    pub partial: f32,
    pub game_time: i64,
    /// `Level.getMaxY` (End gateway beams while spawning).
    pub max_y: i32,
    pub world: &'a World,
    pub sprites: &'a HashMap<String, Rect>,
    /// The packs' OptiFine emissive overlays of the sprites.
    pub emissive: &'a horizon_optifine::emissive::Emissive,
    /// Atlas sprites that contain a texel with fractional alpha. Static
    /// geometry stays on the cutout pipeline; these models keep the blended
    /// entity path so resource packs retain their alpha behavior.
    pub translucent_sprites: &'a HashSet<String>,
    /// Changes on every atlas/resource reload, even if sprite rectangles do not.
    pub atlas_revision: u64,
    pub nether: bool,
    /// Stored chest lid openness (`ChestLidController.getOpenNess`) at a position.
    pub lid: &'a dyn Fn([i32; 3]) -> f32,
    /// Sign block-entity data at a position.
    pub sign: &'a dyn Fn([i32; 3]) -> Option<&'a SignData>,
    /// Monotonic revision of the sign store backing `sign` (e.g.
    /// `World::block_entities.sign_revision()`). When `Some(rev)` matches a
    /// cached sign entry's revision, deep `SignData` comparison is skipped.
    /// `None` always compares `SignData` directly.
    pub sign_revision: Option<u64>,
    /// Visits banner layers at a position: pattern texture and RGB tint, bottom first.
    pub banner: &'a dyn Fn([i32; 3], &mut dyn FnMut(&str, u32)),
    /// The skin sprite a `player_head` shows at a position (`SkullBlockRenderer`
    /// profile → skin): a downloaded `skins/<sha1>` slot or the profile's
    /// `DefaultPlayerSkin` fallback; None keeps `SKIN_BY_TYPE` (`DefaultPlayerSkin.getDefaultTexture`, slim steve).
    pub skull: &'a dyn Fn([i32; 3]) -> Option<String>,
    /// Font glyph: atlas cell (none for blank glyphs such as the space), box and advance.
    pub glyph: &'a dyn Fn(char) -> Glyph,
    /// Font providers, effects and random glyphs for styled sign text.
    pub font: Option<&'a Font>,
    /// Changes whenever a sign's text may come out differently: `Font::epoch`, as `glyph`
    /// may answer differently, and `lang::generation`, for translatable text. Sign text
    /// laid out under another value is laid out again.
    pub glyphs: (u64, u64),
    /// Per-block visibility for dynamic, animated, or uncached models. Bounds
    /// are world-space and conservatively include model animation extents.
    pub dynamic_visible: Option<&'a dyn Fn([i32; 3], u32, DVec3, DVec3) -> bool>,
    /// Live world only, never item, GUI or detached block draws.
    pub submission: Option<&'a dyn Submission>,
    /// Simple Distant Decorations: blocks past which signs draw no text and banners do
    /// not wave; 0 is off.
    pub simple_from: u32,
}

impl Scene<'_> {
    fn submission_for(&self, state: u32) -> Option<&dyn Submission> {
        self.submission.filter(|s| {
            s.states()
                .get(state as usize)
                .is_some_and(|&mask| mask != 0)
        })
    }
}

/// Empty by default (a dedicated server): no state has a block entity model.
#[derive(Default)]
pub struct BlockEntityRenderer {
    vanilla: Arc<BlockEntityShapes>,
    /// What draws: `vanilla`, or the packs' custom entity models over it.
    shapes: RwLock<Arc<BlockEntityShapes>>,
    kinds: Kinds,
    /// Item id to its `PROVIDES_POTTERY_PATTERN` side texture (`Sheets.DECORATED_POT_MAPPER`).
    pot_patterns: std::sync::RwLock<HashMap<String, String>>,
    /// `Block.shouldRenderFace` for End gateway faces (its occlusion pair cache needs a lock).
    visibility: Option<Mutex<FaceVisibility>>,
    sign_texts: Mutex<SignTexts>,
    /// Stable model geometry, relative to its block, for cacheable entities.
    static_geometry: Mutex<StaticGeometry>,
    /// Still skulls and heads, drawn as instances.
    still: Mutex<StillSkulls>,
    sign_cache_enabled: AtomicBool,
    static_cache_has_data: AtomicBool,
    empty_snapshot_revision: AtomicU64,
    /// The signs and banners drawn simply ([`Scene::simple_from`]).
    distant: Mutex<DistantDecorations<[i32; 3]>>,
}
/// Individually enabled caches for block entities with static or separable
/// geometry. Sign boards and beds are block models in the terrain mesh; only
/// sign text has a renderer-side cache.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheOptions {
    pub shulker_boxes: bool,
    pub signs: bool,
    pub decorated_pots: bool,
    pub bells: bool,
    pub chests: bool,
    pub banners: bool,
    pub copper_golem_statues: bool,
}
/// Independent section inputs to cached block-entity geometry. `mesh` changes
/// on every upload (including light updates); `block_entities` changes only
/// when that section's block-entity membership or states change.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StaticSectionRevision {
    pub mesh: u64,
    pub block_entities: u64,
}
impl CacheOptions {
    /// Whether anything is cached per section.
    pub fn any_model_cache(self) -> bool {
        self.shulker_boxes
            || self.decorated_pots
            || self.bells
            || self.chests
            || self.banners
            || self.copper_golem_statues
            || self.signs
    }
}
/// The block-entity models and what is baked from them: vanilla's, or the packs' custom entity
/// models over them ([`crate::block_entity_cem`]).
#[derive(Default)]
pub struct BlockEntityShapes {
    models: HashMap<&'static str, ModelPart>,
    /// Closed chest geometry by chest model: dimension lighting, horizontal facing.
    closed_chests: HashMap<&'static str, [[Vec<Vertex>; 4]; 2]>,
    /// Closed shulker box geometry: dimension lighting, facing (`SHULKER_FACINGS`).
    closed_shulkers: Option<[[Vec<Vertex>; 6]; 2]>,
    /// A `.jem`'s texture (atlas name) by model, drawn instead of vanilla's.
    textures: HashMap<&'static str, String>,
}
/// The chest models, each baked with its lid closed.
const CHEST_MODELS: [&str; 7] = [
    "chest",
    "double_chest_left",
    "double_chest_right",
    "trapped_chest",
    "trapped_chest_left",
    "trapped_chest_right",
    "ender_chest",
];
impl BlockEntityShapes {
    fn new(
        models: HashMap<&'static str, ModelPart>,
        textures: HashMap<&'static str, String>,
    ) -> Self {
        let closed_chests = CHEST_MODELS
            .iter()
            .filter_map(|key| Some((*key, closed_chest(models.get(key)?))))
            .collect();
        let closed_shulkers = models.get("shulker_box").map(closed_shulker);
        Self {
            models,
            closed_chests,
            closed_shulkers,
            textures,
        }
    }
    /// The texture model `key` draws with: its `.jem`'s when the atlas has it, else `vanilla`.
    fn texture<'a>(
        &'a self,
        key: &str,
        vanilla: &'a str,
        sprites: &HashMap<String, Rect>,
    ) -> &'a str {
        match self.textures.get(key) {
            Some(texture) if sprites.contains_key(texture) => texture,
            _ => vanilla,
        }
    }
}
/// A chest model with its lid closed, for each dimension lighting and horizontal facing, its UVs
/// over the whole texture.
fn closed_chest(model: &ModelPart) -> [[Vec<Vertex>; 4]; 2] {
    [false, true].map(|nether| {
        [0.0f32, 90.0, 180.0, 270.0].map(|y_rot| {
            let mut vertices = Vec::new();
            draw_part(
                model,
                "root",
                around(
                    Mat4::from_rotation_y((-y_rot).to_radians()),
                    Vec3::new(0.5, 0.0, 0.5),
                ),
                &|name, p| {
                    if name == "lid" || name == "lock" {
                        p[3] = crate::block_entity_anim::chest_lid_x_rot(0.0);
                    }
                },
                Paint {
                    sprite: Rect {
                        u0: 0.0,
                        v0: 0.0,
                        u1: 1.0,
                        v1: 1.0,
                        w: 16,
                        h: 16,
                    },
                    tint: 0xFFFFFF,
                    light: 0,
                    lights: diffuse_lights(nether),
                    glow: None,
                },
                &mut vertices,
            );
            vertices
        })
    })
}
const SHULKER_FACINGS: [&str; 6] = ["down", "up", "north", "south", "west", "east"];

#[inline]
fn shulker_facing_index(facing: &str) -> usize {
    match facing {
        "down" => 0,
        "north" => 2,
        "south" => 3,
        "west" => 4,
        "east" => 5,
        _ => 1,
    }
}

/// A shulker box model with its lid closed (`progress == 0.0`), for each
/// dimension lighting and facing, its UVs over the whole texture.
fn closed_shulker(model: &ModelPart) -> [[Vec<Vertex>; 6]; 2] {
    [false, true].map(|nether| {
        SHULKER_FACINGS.map(|facing| {
            let mut vertices = Vec::new();
            let m = Mat4::from_translation(Vec3::splat(0.5))
                * Mat4::from_scale(Vec3::splat(0.9995))
                * Mat4::from_quat(direction_rotation(facing))
                * Mat4::from_scale(Vec3::new(1.0, -1.0, -1.0))
                * Mat4::from_translation(Vec3::new(0.0, -1.0, 0.0));
            draw_part(
                model,
                "root",
                m,
                &|name, p| {
                    if name == "lid" {
                        p[0] = 0.0;
                        p[1] = 24.0;
                        p[2] = 0.0;
                        p[4] = 0.0;
                    }
                },
                Paint {
                    sprite: Rect {
                        u0: 0.0,
                        v0: 0.0,
                        u1: 1.0,
                        v1: 1.0,
                        w: 16,
                        h: 16,
                    },
                    tint: 0xFFFFFF,
                    light: 0,
                    lights: diffuse_lights(nether),
                    glow: None,
                },
                &mut vertices,
            );
            vertices
        })
    })
}
/// Laid-out sign text by position. `AbstractSignRenderer` lays the text out
/// again each frame, glyph by glyph; its vertices only change with what is
/// in the key, so they are kept relative to the block and moved to the camera.
#[derive(Default)]
struct SignTexts {
    signs: FxHashMap<[i32; 3], SignTextEntry>,
    /// Game time of the last sweep of signs out of view.
    swept: i64,
}
impl SignTexts {
    fn sweep(&mut self, now: i64) {
        if (now - self.swept).abs() >= SIGN_TEXT_KEEP {
            self.swept = now;
            self.signs
                .retain(|_, e| (now - SIGN_TEXT_KEEP..=now).contains(&e.used));
        }
    }
}
struct SignTextEntry {
    state: u32,
    data: SignData,
    packed: u8,
    /// Within the glowing text outline's distance (only kept for glowing text).
    near: bool,
    glyphs: (u64, u64),
    atlas_revision: u64,
    sign_revision: Option<u64>,
    /// Game time it was last drawn.
    used: i64,
    vertices: Vec<Vertex>,
    animated: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct StaticKey {
    state: u32,
    light: u8,
    nether: bool,
    /// Stable model pose inputs, used by opened but settled shulker boxes.
    pose: [u32; 2],
    /// Atlas coordinates detect UV changes. The enclosing StaticEntry also
    /// carries an atlas identity for reloads that preserve these coordinates.
    /// Static candidates use at most five sprites (a decorated pot's sides).
    sprite_rects: [Option<[u32; 6]>; 5],
    sprite_count: u8,
}
/// What a cached sign text was laid out from, beyond its [`StaticKey`].
struct SignSource {
    data: SignData,
    revision: Option<u64>,
    glyphs: (u64, u64),
}
struct StaticEntry {
    sign: Option<Box<SignSource>>,
    key: StaticKey,
    pot_sherds: Option<[Option<String>; 4]>,
    section_revision: StaticSectionRevision,
    atlas_revision: u64,
    used: i64,
    validated_frame: u64,
    vertices: Vec<Vertex>,
}
/// One section of cached block-entity geometry, stored in section-local space.
/// The render thread uploads each section independently and only draws the
/// sections intersecting its coarse frustum set.
#[derive(Clone)]
pub struct StaticSectionSnapshot {
    pub section: [i32; 3],
    pub origin: [i32; 3],
    pub revision: u64,
    pub entities: u32,
    pub vertices: Arc<[Vertex]>,
    /// Holds sign text, which blends where a pack's font has partly clear pixels.
    pub blended: bool,
}
#[derive(Clone, Copy, Debug, Default)]
pub struct StaticCacheFrameStats {
    /// Number of per-section CPU snapshots rebuilt this frame.
    pub snapshot_rebuilds: u64,
    /// Vertex bytes generated by those CPU rebuilds.
    pub snapshot_bytes_built: u64,
    /// Identity of the published section list; changes only when cached
    /// geometry changes so the GPU cache can skip per-frame scans.
    pub snapshot_revision: u64,
    /// Vertex bytes actually written to static GPU buffers this frame.
    pub static_bytes_uploaded: u64,
    pub static_entities_drawn: u64,
    pub dynamic_entities_drawn: u64,
}
#[derive(Default)]
struct StaticSectionGeometry {
    revision: u64,
    entities: u32,
    vertices: Arc<[Vertex]>,
    dirty: bool,
    blended: bool,
}
#[derive(Default)]
struct RenderCacheResult {
    visible_sections: Vec<[i32; 3]>,
    stats: StaticCacheFrameStats,
}
fn static_candidate(kind: &Kind, options: CacheOptions) -> bool {
    matches!(kind, Kind::Chest { .. } if options.chests)
        || matches!(kind, Kind::Shulker { .. } if options.shulker_boxes)
        || matches!(kind, Kind::Bell if options.bells)
        || matches!(kind, Kind::Banner { .. } if options.banners)
        || matches!(kind, Kind::DecoratedPot { .. } if options.decorated_pots)
        || matches!(kind, Kind::CopperGolem { .. } if options.copper_golem_statues)
        || matches!(kind, Kind::Sign { .. } if options.signs)
}

#[derive(Default)]
struct StaticGeometry {
    /// Small sorted lists by section. Block entities arrive section by
    /// section, so the map is touched only at section boundaries and a local
    /// 12-bit position index replaces a hash lookup for each model.
    sections: FxHashMap<[i32; 3], Vec<(u16, StaticEntry)>>,
    section_geometry: FxHashMap<[i32; 3], StaticSectionGeometry>,
    dirty_sections: Vec<[i32; 3]>,
    len: usize,
    swept: i64,
    options: Option<CacheOptions>,
    published: Arc<[StaticSectionSnapshot]>,
    published_dirty: bool,
    published_revision: u64,
    visible_sections: Vec<[i32; 3]>,
    reconciled_membership_revision: Option<u64>,
    next_section_revision: u64,
    frame_stamp: u64,
    snapshot_rebuilds: u64,
    snapshot_bytes_built: u64,
}
impl StaticGeometry {
    fn clear_to_empty(&mut self, options: CacheOptions) {
        self.sections.clear();
        self.section_geometry.clear();
        self.dirty_sections.clear();
        self.len = 0;
        self.published = Arc::from([]);
        self.published_revision = next_static_snapshot_revision();
        self.published_dirty = false;
        self.options = Some(options);
    }

    fn mark_section_dirty(&mut self, section: [i32; 3]) {
        let geometry = self.section_geometry.entry(section).or_default();
        if !geometry.dirty {
            geometry.dirty = true;
            self.dirty_sections.push(section);
        }
        self.published_dirty = true;
    }

    fn reconcile_sections(&mut self, revision: &dyn Fn([i32; 3]) -> Option<StaticSectionRevision>) {
        let cached = self.sections.keys().copied().collect::<Vec<_>>();
        for section in cached {
            let current = revision(section);
            let membership_changed = self
                .sections
                .get(&section)
                .and_then(|entries| entries.first())
                .is_some_and(|(_, entry)| {
                    current.is_none_or(|current| {
                        current.block_entities != entry.section_revision.block_entities
                    })
                });
            if membership_changed {
                if let Some(entries) = self.sections.remove(&section) {
                    self.len = self.len.saturating_sub(entries.len());
                }
                self.section_geometry.remove(&section);
                self.published_dirty = true;
            }
        }
    }

    fn sweep(&mut self, now: i64) {
        if (now - self.swept).abs() >= SIGN_TEXT_KEEP {
            self.swept = now;
            let before = self.len;
            let mut emptied = Vec::new();
            let mut changed = Vec::new();
            self.sections.retain(|section, entries| {
                let old_len = entries.len();
                entries.retain(|(_, entry)| (now - SIGN_TEXT_KEEP..=now).contains(&entry.used));
                if entries.len() != old_len {
                    changed.push(*section);
                }
                if entries.is_empty() {
                    emptied.push(*section);
                }
                !entries.is_empty()
            });
            for section in changed {
                self.mark_section_dirty(section);
            }
            for section in emptied {
                self.section_geometry.remove(&section);
            }
            self.len = self.sections.values().map(Vec::len).sum();
            self.published_dirty |= self.len != before;
        }
    }

    fn snapshot(
        &mut self,
        min_y: i32,
        mut visible_sections: Vec<[i32; 3]>,
    ) -> (
        Arc<[StaticSectionSnapshot]>,
        Vec<[i32; 3]>,
        StaticCacheFrameStats,
    ) {
        visible_sections.sort_unstable();
        visible_sections.dedup();
        self.visible_sections = visible_sections;

        let mut rebuilt = 0;
        let mut bytes_built = 0;
        for section in std::mem::take(&mut self.dirty_sections) {
            let Some(entries) = self.sections.get(&section) else {
                continue;
            };
            let Some(geometry) = self.section_geometry.get_mut(&section) else {
                continue;
            };
            if !geometry.dirty {
                continue;
            }
            let mut vertices = Vec::new();
            for &(local, ref entry) in entries {
                let block_offset = Vec3::new(
                    f32::from(local & 15),
                    f32::from((local >> 8) & 15),
                    f32::from((local >> 4) & 15),
                );
                append_translated(&mut vertices, &entry.vertices, block_offset);
            }
            bytes_built += (vertices.len() * std::mem::size_of::<Vertex>()) as u64;
            rebuilt += 1;
            geometry.vertices = vertices.into();
            geometry.blended = entries.iter().any(|(_, entry)| {
                let still_banner = entry.key.pose[1] != 0;
                (entry.sign.is_some() || still_banner) && !entry.vertices.is_empty()
            });
            geometry.entities = entries
                .iter()
                .filter(|(_, entry)| !entry.vertices.is_empty())
                .count() as u32;
            self.next_section_revision = next_static_snapshot_revision();
            geometry.revision = self.next_section_revision;
            geometry.dirty = false;
            self.published_dirty = true;
        }
        if self.published_dirty {
            let mut published = self
                .section_geometry
                .iter()
                .filter(|(_, geometry)| !geometry.vertices.is_empty())
                .map(|(&section, geometry)| StaticSectionSnapshot {
                    section,
                    origin: [section[0] * 16, min_y + section[1] * 16, section[2] * 16],
                    revision: geometry.revision,
                    entities: geometry.entities,
                    vertices: geometry.vertices.clone(),
                    blended: geometry.blended,
                })
                .collect::<Vec<_>>();
            published.sort_unstable_by_key(|snapshot| snapshot.section);
            self.published = published.into();
            self.published_revision = next_static_snapshot_revision();
            self.published_dirty = false;
        }
        self.snapshot_rebuilds += rebuilt;
        self.snapshot_bytes_built += bytes_built;
        let stats = StaticCacheFrameStats {
            snapshot_rebuilds: rebuilt,
            snapshot_bytes_built: bytes_built,
            snapshot_revision: self.published_revision,
            ..Default::default()
        };
        (
            self.published.clone(),
            std::mem::take(&mut self.visible_sections),
            stats,
        )
    }
}
fn sprite_rect_key(scene: &Scene, texture: &str) -> Option<[u32; 6]> {
    scene.sprites.get(texture).copied().map(|sprite| {
        [
            sprite.u0.to_bits(),
            sprite.v0.to_bits(),
            sprite.u1.to_bits(),
            sprite.v1.to_bits(),
            sprite.w,
            sprite.h,
        ]
    })
}

fn camera_relative(pos: [i32; 3], camera: DVec3) -> Vec3 {
    (DVec3::from_array(pos.map(f64::from)) - camera).as_vec3()
}

fn append_translated(out: &mut Vec<Vertex>, vertices: &[Vertex], offset: Vec3) {
    out.extend(vertices.iter().map(|v| Vertex {
        pos: (Vec3::from_array(v.pos) + offset).to_array(),
        ..*v
    }));
}

#[inline]
fn static_section(pos: [i32; 3], min_y: i32) -> [i32; 3] {
    [pos[0] >> 4, (pos[1] - min_y) >> 4, pos[2] >> 4]
}
#[inline]
fn static_local_index(pos: [i32; 3], min_y: i32) -> u16 {
    ((((pos[1] - min_y) & 15) << 8) | ((pos[2] & 15) << 4) | (pos[0] & 15)) as u16
}
/// Game ticks a sign's text is kept after it was last drawn.
const SIGN_TEXT_KEEP: i64 = 100;
/// Bound retained static model geometry when a player has visited many
/// block-entity positions in the last few seconds.
const STATIC_GEOMETRY_MAX_ENTRIES: usize = 4096;
fn next_static_snapshot_revision() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}
const MODELS: [(&str, &str); 27] = [
    ("chest", "minecraft:chest#main"),
    ("double_chest_left", "minecraft:double_chest_left#main"),
    ("double_chest_right", "minecraft:double_chest_right#main"),
    ("shulker_box", "minecraft:shulker_box#main"),
    ("standing_banner", "minecraft:standing_banner#main"),
    ("standing_banner_flag", "minecraft:standing_banner#flag"),
    ("wall_banner", "minecraft:wall_banner#main"),
    ("wall_banner_flag", "minecraft:wall_banner#flag"),
    ("skeleton_skull", "minecraft:skeleton_skull#main"),
    (
        "wither_skeleton_skull",
        "minecraft:wither_skeleton_skull#main",
    ),
    ("zombie_head", "minecraft:zombie_head#main"),
    ("creeper_head", "minecraft:creeper_head#main"),
    ("dragon_skull", "minecraft:dragon_skull#main"),
    ("piglin_head", "minecraft:piglin_head#main"),
    ("player_head", "minecraft:player_head#main"),
    ("bell", "minecraft:bell#main"),
    ("book", "minecraft:book#main"),
    ("conduit_shell", "minecraft:conduit#shell"),
    ("conduit_cage", "minecraft:conduit#cage"),
    ("conduit_wind", "minecraft:conduit#wind"),
    ("conduit_eye", "minecraft:conduit#eye"),
    ("decorated_pot_base", "minecraft:decorated_pot_base#main"),
    ("decorated_pot_sides", "minecraft:decorated_pot_sides#main"),
    ("copper_golem", "minecraft:copper_golem#main"),
    (
        "copper_golem_running",
        "minecraft:copper_golem_running#main",
    ),
    (
        "copper_golem_sitting",
        "minecraft:copper_golem_sitting#main",
    ),
    ("copper_golem_star", "minecraft:copper_golem_star#main"),
];
/// `BlockEntityRenderer.getViewDistance` default.
const VIEW_DISTANCE: f64 = 64.0;

/// Sentinel position used by [`BlockEntityRenderer::render_state`] when drawing a block state's
/// special model without a block entity in the world.
const STANDALONE_POS: [i32; 3] = [i32::MAX; 3];

mod still_skulls;
use still_skulls::StillSkulls;
pub use still_skulls::{
    Rest, SkullCandidates, SkullCorner, SkullInstance, SkullRun, SkullSection, SkullWorld,
    StillSkullFrame,
};
#[path = "decorated_pot_patterns.rs"]
mod pot_patterns;

impl BlockEntityRenderer {
    pub fn load(
        root: &ResourceRoot,
        registry: &BlockRegistry,
        defaults: &horizon_world::item_defaults::ItemDefaults,
    ) -> Result<Self> {
        let visibility = load_visibility(root.prepared(), registry)?;
        Self::load_with_visibility(root, registry, visibility, defaults)
    }
    /// [`BlockEntityRenderer::load`] over the face visibility the meshes use
    /// (`MeshTables::visibility`): a clone shares its shapes and their faces.
    pub fn load_with_visibility(
        root: &ResourceRoot,
        registry: &BlockRegistry,
        visibility: FaceVisibility,
        defaults: &horizon_world::item_defaults::ItemDefaults,
    ) -> Result<Self> {
        Self::load_with_visibility_models_and_defaults(root, registry, visibility, None, defaults)
    }

    /// Reuse the startup batch's decoded entity models and shared item defaults.
    pub fn load_with_visibility_models_and_defaults(
        root: &ResourceRoot,
        registry: &BlockRegistry,
        visibility: FaceVisibility,
        models: Option<&Value>,
        defaults: &horizon_world::item_defaults::ItemDefaults,
    ) -> Result<Self> {
        let owned_models = if models.is_none() {
            Some(serde_json::from_slice::<Value>(&std::fs::read(
                root.prepared().join("entity-models.json"),
            )?)?)
        } else {
            None
        };
        let all = models.or(owned_models.as_ref()).expect("entity models");
        let models = MODELS
            .iter()
            .filter_map(|(key, layer)| all.get(*layer).map(|v| (*key, ModelPart::parse(v))))
            .collect();
        let mut renderer = Self::new(models, registry);
        renderer.visibility = Some(Mutex::new(visibility));
        // The packs' custom entity models (`.jem` files), before anything draws.
        renderer.set_shapes(renderer.shapes_for(root.source()));
        // Sherd items: provides_pottery_pattern -> decorated_pot_pattern asset id.
        renderer.pot_patterns =
            pot_patterns::load_pot_patterns(root.source(), defaults.entries())?.into();
        Ok(renderer)
    }
    fn new(models: HashMap<&'static str, ModelPart>, registry: &BlockRegistry) -> Self {
        let vanilla = Arc::new(BlockEntityShapes::new(models, HashMap::new()));
        let kinds = (0..registry.len() as u32)
            .map(|id| {
                registry.state(BlockStateId(id)).map_or(Kind::None, |s| {
                    let prop = |k: &str| s.properties.get(k).cloned();
                    match classify(&s.name, &prop) {
                        Kind::EndGateway { .. } => Kind::EndGateway { state: id },
                        kind => kind,
                    }
                })
            })
            .collect();
        Self {
            shapes: RwLock::new(vanilla.clone()),
            vanilla,
            kinds,
            pot_patterns: Default::default(),
            visibility: None,
            sign_texts: Mutex::default(),
            static_geometry: Mutex::default(),
            still: Mutex::default(),
            sign_cache_enabled: AtomicBool::new(false),
            static_cache_has_data: AtomicBool::new(false),
            empty_snapshot_revision: AtomicU64::new(0),
            distant: Mutex::default(),
        }
    }
    /// The models the packs under `root` give, their `.jem` files over vanilla's, for
    /// [`Self::set_shapes`] (a pack reload): vanilla's own, shared, without any.
    pub fn shapes_for(&self, root: &ResourceSource) -> Arc<BlockEntityShapes> {
        match crate::block_entity_cem::reshape(root, &self.vanilla.models) {
            Some((models, textures)) => Arc::new(BlockEntityShapes::new(models, textures)),
            None => self.vanilla.clone(),
        }
    }
    pub fn set_shapes(&self, shapes: Arc<BlockEntityShapes>) {
        let changed = {
            let mut current = self.shapes.write().unwrap_or_else(PoisonError::into_inner);
            if Arc::ptr_eq(&current, &shapes) {
                false
            } else {
                *current = shapes;
                true
            }
        };
        if changed {
            self.invalidate_static_geometry();
        }
    }

    /// The sherd component names a holder, not an asset. Replacing a pattern
    /// also invalidates the static mesh for pots that are already visible.
    pub fn bind_pot_patterns<'a>(
        &self,
        defaults: &std::collections::BTreeMap<String, serde_json::Value>,
        entries: impl Iterator<Item = (&'a str, &'a serde_json::Value)>,
    ) {
        let assets: HashMap<_, _> = entries
            .filter_map(|(id, v)| Some((id, v["asset_id"].as_str()?)))
            .collect();
        let mut next = HashMap::new();
        for (item, components) in defaults {
            if let Some(id) = components["minecraft:provides_pottery_pattern"].as_str()
                && let Some(asset) = assets.get(id)
            {
                next.insert(
                    item.clone(),
                    pot_patterns::decorated_pot_pattern_sprite(asset),
                );
            }
        }
        let mut patterns = self
            .pot_patterns
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        if *patterns != next {
            *patterns = next;
            drop(patterns);
            self.invalidate_static_geometry();
        }
    }

    fn invalidate_static_geometry(&self) {
        if let Ok(mut cache) = self.static_geometry.lock() {
            *cache = StaticGeometry::default();
            if self.static_cache_has_data.swap(false, Ordering::Relaxed) {
                let rev = next_static_snapshot_revision();
                cache.published_revision = rev;
                self.empty_snapshot_revision.store(rev, Ordering::Relaxed);
            }
        }
    }
    fn shapes(&self) -> Arc<BlockEntityShapes> {
        self.shapes
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
    /// A mod's signs, known by class where vanilla's go by name (`classify`).
    pub fn add_mod_signs(&mut self, facts: &crate::blocks::BlockFacts, registry: &BlockRegistry) {
        for id in 0..self.kinds.len() {
            let state = BlockStateId(id as u32);
            if let (Some(form), Some(s)) = (facts.get(state).sign_form(), registry.state(state)) {
                let prop = |k: &str| s.properties.get(k).cloned();
                self.kinds.set(id, sign(form.hanging, form.wall, &prop));
            }
        }
    }
    fn kind(&self, state: u32) -> &Kind {
        self.kinds.get(state as usize).unwrap_or(&Kind::None)
    }
    fn dynamic_bounds(
        &self,
        scene: &Scene,
        pos: [i32; 3],
        kind: &Kind,
        chest_openness: Option<(f32, Option<[i32; 3]>)>,
    ) -> (DVec3, DVec3) {
        let [x, y, z] = pos.map(f64::from);
        let mut lo = DVec3::new(x, y, z);
        let mut hi = DVec3::new(x + 1.0, y + 1.0, z + 1.0);
        match kind {
            Kind::Chest { double_with, .. } => {
                if let Some(offset) = double_with {
                    lo.x += f64::from(offset[0].min(0));
                    lo.z += f64::from(offset[2].min(0));
                    hi.x += f64::from(offset[0].max(0));
                    hi.z += f64::from(offset[2].max(0));
                }
                let (open, _) =
                    chest_openness.unwrap_or_else(|| self.drawn_chest_openness(scene, pos, kind));
                if open != 0.0 {
                    // The lid pivots up from the rear edge. Its longest corner
                    // rises by less than one block in the fully open pose.
                    hi.y += 0.8;
                }
            }
            Kind::Shulker { facing, .. } => {
                let offset = step(facing);
                lo.x += f64::from(offset[0].min(0)) * 0.52;
                lo.y += f64::from(offset[1].min(0)) * 0.52;
                lo.z += f64::from(offset[2].min(0)) * 0.52;
                hi.x += f64::from(offset[0].max(0)) * 0.52;
                hi.y += f64::from(offset[1].max(0)) * 0.52;
                hi.z += f64::from(offset[2].max(0)) * 0.52;
            }
            Kind::Banner { wall: false, .. } => {
                hi.y += 1.0;
                lo.x -= 0.05;
                lo.z -= 0.05;
                hi.x += 0.05;
                hi.z += 0.05;
            }
            Kind::Banner { wall: true, .. } => {
                lo.y -= 1.0;
                lo.x -= 0.05;
                lo.z -= 0.05;
                hi.x += 0.05;
                hi.z += 0.05;
            }
            Kind::Sign { hanging: true, .. } => {
                lo.y -= 1.0;
                lo.x -= 0.15;
                lo.z -= 0.15;
                hi.x += 0.15;
                hi.z += 0.15;
            }
            Kind::Sign { hanging: false, .. } => {
                hi.y += 0.3;
                lo.x -= 0.02;
                lo.z -= 0.02;
                hi.x += 0.02;
                hi.z += 0.02;
            }
            Kind::EnchantingTable | Kind::Lectern { .. } => {
                // The book and statue models rise above the block's collision
                // cube; include their full rendered height and rotated corners.
                hi.y += 1.0;
                lo.x -= 0.25;
                lo.z -= 0.25;
                hi.x += 0.25;
                hi.z += 0.25;
            }
            Kind::CopperGolem { .. } => {
                // The statue pose rotates around the root, so some variants
                // extend below the block as well as above it.
                lo.y -= 1.0;
                hi.y += 1.0;
                lo.x -= 0.25;
                lo.z -= 0.25;
                hi.x += 0.25;
                hi.z += 0.25;
            }
            Kind::Conduit => {
                // Its animated cage is centered above the conduit block and
                // the wind model spans multiple cells. The caller bypasses
                // voxel occlusion for envelopes this tall, but retains frustum
                // culling with this conservative volume.
                lo.x -= 1.0;
                lo.y -= 1.0;
                lo.z -= 1.0;
                hi.x += 1.0;
                hi.y += 1.0;
                hi.z += 1.0;
            }
            Kind::Bell => {
                // The bell's pivoted swing moves its corners slightly outside
                // the block even though the model starts centered in it.
                lo.x -= 0.1;
                lo.y -= 0.1;
                lo.z -= 0.1;
                hi.x += 0.1;
                hi.y += 0.1;
                hi.z += 0.1;
            }
            Kind::Skull { .. } => {
                // Wall-mounted and dragon heads can protrude from their block.
                lo.x -= 0.25;
                lo.y -= 0.25;
                lo.z -= 0.25;
                hi.x += 0.25;
                hi.y += 0.25;
                hi.z += 0.25;
            }
            Kind::EndGateway { .. } => {
                let anim = (scene.anim)(pos, AnimKind::Gateway);
                let beam = gateway_beam(anim.gateway, scene.partial, scene.max_y, scene.game_time);
                let height = f64::from(beam.height.max(0));
                lo.y -= height;
                hi.y += height;
            }
            _ => {}
        }
        (lo, hi)
    }

    fn is_dynamic_visible(
        &self,
        scene: &Scene,
        shapes: &Arc<BlockEntityShapes>,
        pos: [i32; 3],
        state: u32,
        kind: &Kind,
        chest_openness: Option<(f32, Option<[i32; 3]>)>,
    ) -> bool {
        let Some(visible) = scene.dynamic_visible else {
            return true;
        };
        if matches!(kind, Kind::EndGateway { .. }) {
            return true;
        }
        // A pack model may extend outside the vanilla envelope. Keep that
        // geometry on the uncullable path unless its model bounds are known.
        if !Arc::ptr_eq(shapes, &self.vanilla) {
            return true;
        }
        let (lo, hi) = self.dynamic_bounds(scene, pos, kind, chest_openness);
        visible(pos, state, lo, hi)
    }

    fn cached_entry_is_current(
        &self,
        scene: &Scene,
        pos: [i32; 3],
        state: u32,
        kind: &Kind,
        options: CacheOptions,
        entry: &StaticEntry,
        section_revision: StaticSectionRevision,
        chest_openness: Option<(f32, Option<[i32; 3]>)>,
    ) -> bool {
        if entry.key.state != state
            || entry.key.nether != scene.nether
            || entry.section_revision != section_revision
            || entry.atlas_revision != scene.atlas_revision
            || !static_candidate(kind, options)
        {
            return false;
        }
        match kind {
            Kind::Chest { .. } => {
                let (open, other) =
                    chest_openness.unwrap_or_else(|| self.drawn_chest_openness(scene, pos, kind));
                if open != 0.0 {
                    return false;
                }
                let mut light = scene.world.light(pos[0], pos[1], pos[2]);
                if let Some(other) = other {
                    let other_light = scene.world.light(other[0], other[1], other[2]);
                    light = (light >> 4).max(other_light >> 4) << 4
                        | (light & 15).max(other_light & 15);
                }
                entry.key.light == light
            }
            Kind::Shulker { .. } => {
                let (progress, old) = (scene.anim)(pos, AnimKind::Shulker).shulker;
                progress == old && progress.to_bits() == entry.key.pose[0]
            }
            Kind::Bell => (scene.anim)(pos, AnimKind::Bell).bell_shake.is_none(),
            Kind::Banner { .. } => entry.key.pose == self.banner_key_pose(scene, pos),
            Kind::CopperGolem { .. } => true,
            Kind::Sign { .. } => entry.sign.as_deref().is_some_and(|source| {
                let near = sign_outline_near(scene, pos, &source.data);
                source.glyphs == scene.glyphs
                    && (source.revision.is_some() && source.revision == scene.sign_revision
                        || (scene.sign)(pos).is_some_and(|data| source.data == *data))
                    && !scene.font.is_some_and(Font::world_text_pages)
                    && entry.key.light == scene.world.light(pos[0], pos[1], pos[2])
                    && entry.key.pose[0] == u32::from(near)
            }),
            // Sherd textures come from block-entity NBT. Re-resolve these few
            // item ids without repeating five atlas lookups on every frame.
            Kind::DecoratedPot { .. } => {
                let anim = (scene.anim)(pos, AnimKind::DecoratedPot);
                !anim
                    .wobble
                    .is_some_and(|(_, progress)| (0.0..=1.0).contains(&progress))
                    && entry.pot_sherds.as_ref() == Some(&anim.sherds)
            }
            _ => false,
        }
    }
    pub fn render<'a>(
        &self,
        scene: &Scene,
        blocks: impl Iterator<Item = &'a ([i32; 3], u32)>,
        out: &mut Vec<Vertex>,
    ) {
        let shapes = self.shapes();
        let _ = self.render_inner(
            &shapes,
            scene,
            blocks,
            CacheOptions {
                // Sign geometry has been cached by the renderer for years;
                // keep that behavior for callers that do not provide settings.
                signs: true,
                ..CacheOptions::default()
            },
            out,
            |_, _, _| {},
            |_, _, _, _| {},
            false,
            None,
            false,
            None,
            None,
            0,
            false,
            None,
        );
    }
    /// Draws block entities with only the requested renderer caches enabled.
    /// Dynamic portions continue to use their ordinary animation path.
    pub fn render_with_cache_options<'a>(
        &self,
        scene: &Scene,
        blocks: impl Iterator<Item = &'a ([i32; 3], u32)>,
        options: CacheOptions,
        out: &mut Vec<Vertex>,
    ) {
        let shapes = self.shapes();
        let mut cache_guard = if options.any_model_cache() {
            self.static_cache_has_data.store(true, Ordering::Relaxed);
            self.static_geometry.lock().ok()
        } else {
            None
        };
        let _ = self.render_inner(
            &shapes,
            scene,
            blocks,
            options,
            out,
            |_, _, _| {},
            |_, _, _, _| {},
            false,
            None,
            false,
            None,
            cache_guard.as_deref_mut(),
            0,
            true,
            None,
        );
    }
    /// Renders cacheable block-entity models into per-section snapshots. The
    /// frustum-visible set controls only which section buffers draw; it does
    /// not change their geometry or force an upload.
    pub fn render_with_gpu_cache_options<'a>(
        &self,
        scene: &Scene,
        blocks: impl Iterator<Item = &'a ([i32; 3], u32)>,
        cache_candidates: impl Iterator<Item = &'a ([i32; 3], u32)>,
        options: CacheOptions,
        membership_revision: u64,
        section_revision: impl Fn([i32; 3]) -> Option<StaticSectionRevision>,
        out: &mut Vec<Vertex>,
    ) -> (
        Arc<[StaticSectionSnapshot]>,
        Vec<[i32; 3]>,
        StaticCacheFrameStats,
    ) {
        self.render_with_gpu_cache_and_banners(
            scene,
            blocks,
            cache_candidates,
            options,
            membership_revision,
            section_revision,
            out,
            None,
        )
    }

    /// Like [`Self::render_with_gpu_cache_options`], with waving flags
    /// drawn at their place among the other block and entity draws.
    pub fn render_with_gpu_cache_and_banners<'a>(
        &self,
        scene: &Scene,
        blocks: impl Iterator<Item = &'a ([i32; 3], u32)>,
        cache_candidates: impl Iterator<Item = &'a ([i32; 3], u32)>,
        options: CacheOptions,
        membership_revision: u64,
        section_revision: impl Fn([i32; 3]) -> Option<StaticSectionRevision>,
        out: &mut Vec<Vertex>,
        banners: Option<BannerDraws<'_>>,
    ) -> (
        Arc<[StaticSectionSnapshot]>,
        Vec<[i32; 3]>,
        StaticCacheFrameStats,
    ) {
        let shapes = self.shapes();
        // With all caches disabled, skip `cache_candidates`, `static_geometry` locking,
        // `cache.sweep()` and per-section revision probes.
        if !options.any_model_cache() {
            let snapshot_revision = if self.static_cache_has_data.swap(false, Ordering::Relaxed)
                && let Ok(mut cache) = self.static_geometry.lock()
            {
                cache.clear_to_empty(options);
                self.empty_snapshot_revision
                    .store(cache.published_revision, Ordering::Relaxed);
                cache.published_revision
            } else {
                self.empty_snapshot_revision.load(Ordering::Relaxed)
            };
            let visible = self.render_inner(
                &shapes,
                scene,
                blocks,
                options,
                out,
                |_, _, _| {},
                |_, _, _, _| {},
                false,
                None,
                false,
                None,
                None,
                0,
                false,
                None,
            );
            return (
                Arc::from([]),
                Vec::new(),
                StaticCacheFrameStats {
                    snapshot_revision,
                    dynamic_entities_drawn: visible.stats.dynamic_entities_drawn,
                    ..Default::default()
                },
            );
        }
        self.static_cache_has_data.store(true, Ordering::Relaxed);
        let mut cache_guard = self.static_geometry.lock().ok();
        let frame_stamp = if let Some(cache) = cache_guard.as_deref_mut() {
            cache.frame_stamp = cache.frame_stamp.wrapping_add(1).max(1);
            cache.frame_stamp
        } else {
            0
        };
        // Warm every static model in the nearby loaded sections. This is
        // deliberately independent of the camera frustum, so a turn only
        // changes the section draw list below.
        let mut scratch = Vec::new();
        let _ = self.render_inner(
            &shapes,
            scene,
            cache_candidates,
            options,
            &mut scratch,
            |_, _, _| {},
            |_, _, _, _| {},
            true,
            Some(&section_revision),
            true,
            Some(membership_revision),
            cache_guard.as_deref_mut(),
            frame_stamp,
            true,
            None,
        );
        let visible = self.render_inner(
            &shapes,
            scene,
            blocks,
            options,
            out,
            |_, _, _| {},
            |_, _, _, _| {},
            true,
            Some(&section_revision),
            false,
            None,
            cache_guard.as_deref_mut(),
            frame_stamp,
            false,
            banners,
        );
        cache_guard
            .map(|mut cache| {
                let (sections, visible_sections, mut stats) =
                    cache.snapshot(scene.world.layout().min_y(), visible.visible_sections);
                stats.static_entities_drawn = visible_sections
                    .iter()
                    .filter_map(|section| {
                        sections
                            .binary_search_by_key(section, |snapshot| snapshot.section)
                            .ok()
                            .map(|index| u64::from(sections[index].entities))
                    })
                    .sum();
                stats.dynamic_entities_drawn = visible.stats.dynamic_entities_drawn;
                (sections, visible_sections, stats)
            })
            .unwrap_or_default()
    }
    /// Draws block entities in one section-grouped pass while preserving a
    /// callback boundary around each entity for shader-pack spans.
    pub fn render_with_cache_options_and_callbacks<'a>(
        &self,
        scene: &Scene,
        blocks: impl Iterator<Item = &'a ([i32; 3], u32)>,
        options: CacheOptions,
        membership_revision: u64,
        section_revision: Option<&dyn Fn([i32; 3]) -> Option<StaticSectionRevision>>,
        out: &mut Vec<Vertex>,
        before: impl FnMut([i32; 3], u32, usize),
        after: impl FnMut([i32; 3], u32, usize, &mut Vec<Vertex>),
    ) -> StaticCacheFrameStats {
        let shapes = self.shapes();
        let mut cache_guard = if options.any_model_cache() {
            self.static_cache_has_data.store(true, Ordering::Relaxed);
            self.static_geometry.lock().ok()
        } else {
            None
        };
        self.render_inner(
            &shapes,
            scene,
            blocks,
            options,
            out,
            before,
            after,
            false,
            section_revision,
            false,
            Some(membership_revision),
            cache_guard.as_deref_mut(),
            0,
            true,
            None,
        )
        .stats
    }
    fn render_inner<'a>(
        &self,
        shapes: &Arc<BlockEntityShapes>,
        scene: &Scene,
        blocks: impl Iterator<Item = &'a ([i32; 3], u32)>,
        options: CacheOptions,
        out: &mut Vec<Vertex>,
        mut before: impl FnMut([i32; 3], u32, usize),
        mut after: impl FnMut([i32; 3], u32, usize, &mut Vec<Vertex>),
        gpu_static: bool,
        section_revision: Option<&dyn Fn([i32; 3]) -> Option<StaticSectionRevision>>,
        cache_only: bool,
        membership_revision: Option<u64>,
        mut cache: Option<&mut StaticGeometry>,
        frame_stamp: u64,
        run_housekeeping: bool,
        mut banners: Option<BannerDraws<'_>>,
    ) -> RenderCacheResult {
        let lights = diffuse_lights(scene.nether);
        let clear_sign_texts = self
            .sign_cache_enabled
            .swap(options.signs, Ordering::Relaxed)
            && !options.signs;
        if clear_sign_texts && let Ok(mut sign_cache) = self.sign_texts.lock() {
            sign_cache.signs.clear();
        }
        if run_housekeeping && let Some(cache) = cache.as_deref_mut() {
            if cache.options != Some(options) {
                cache.sections.clear();
                cache.section_geometry.clear();
                cache.dirty_sections.clear();
                cache.len = 0;
                cache.published = Arc::from([]);
                cache.options = Some(options);
                cache.published_dirty = true;
            }
            cache.sweep(scene.game_time);
            if let (Some(revision), Some(membership_revision)) =
                (section_revision, membership_revision)
                && cache.reconciled_membership_revision != Some(membership_revision)
            {
                cache.reconcile_sections(revision);
                cache.reconciled_membership_revision = Some(membership_revision);
            }
        }
        // Lazily acquire the sign-text cache lock once for the entire pass (zero locks
        // on frames without visible signs; one lock + one sweep across all visible signs).
        let mut sign_texts_guard: Option<std::sync::MutexGuard<'_, SignTexts>> = None;
        // The renderer supplies block entities grouped by section. Keep that
        // section's small local cache list out of the map while walking its
        // blocks, then return it when the input advances to another section.
        let mut active_section = None;
        let mut active_section_revision = None;
        let mut active_section_has_geometry = false;
        let mut active_section_pushed_visible = false;
        let mut active_entries = Vec::new();
        let mut result = RenderCacheResult::default();
        let section_min_y = scene.world.layout().min_y();
        let shapes_ref = shapes.as_ref();
        for block in blocks {
            let (pos, state) = *block;
            let start = out.len();
            before(pos, state, start);
            let mut instanced_flag = false;
            'draw: {
                let kind = self.kind(state);
                if matches!(kind, Kind::None) {
                    break 'draw;
                }
                if cache_only && !static_candidate(kind, options) {
                    break 'draw;
                }
                let section = if let Some(cache) = cache.as_deref_mut() {
                    let section = static_section(pos, section_min_y);
                    if active_section != Some(section) {
                        if let Some(previous) = active_section {
                            if active_entries.is_empty() {
                                cache.sections.remove(&previous);
                                if cache.section_geometry.remove(&previous).is_some() {
                                    cache.published_dirty = true;
                                }
                            } else {
                                cache
                                    .sections
                                    .insert(previous, std::mem::take(&mut active_entries));
                            }
                        }
                        active_entries = cache.sections.remove(&section).unwrap_or_default();
                        active_section = Some(section);
                        active_section_revision =
                            section_revision.and_then(|revision| revision(section));
                        active_section_has_geometry = cache.section_geometry.contains_key(&section);
                        active_section_pushed_visible = false;
                    }
                    section
                } else {
                    [0; 3]
                };
                let center = DVec3::new(
                    f64::from(pos[0]) + 0.5,
                    f64::from(pos[1]) + 0.5,
                    f64::from(pos[2]) + 0.5,
                );
                // BlockEntityRenderer.getViewDistance: 256 for End gateways.
                let distance = if matches!(kind, Kind::EndGateway { .. }) {
                    256.0
                } else {
                    VIEW_DISTANCE
                };
                let distance_sq = center.distance_squared(scene.camera);
                // Past Simple Distant Decorations a sign has nothing to draw: its board is terrain.
                let decoration = matches!(kind, Kind::Sign { .. } | Kind::Banner { .. });
                let far = decoration
                    // A preview asks with the setting off: leave the world's answers alone.
                    && scene.simple_from != 0
                    && self
                        .distant
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .is_far(pos, distance_sq, scene.simple_from);
                // A far banner is all in its section's buffer, pole, flag and patterns.
                let still = far && matches!(kind, Kind::Banner { .. });
                let out_of_range = distance_sq > distance * distance || (far && !still);
                let submission = scene.submission_for(state);
                if out_of_range || submission.is_some() {
                    // A watched cell must leave its section buffer even on a warmup
                    // or past the draw distance. For ordinary distant decorations,
                    // only sign text and a still banner's flag need removing.
                    if (submission.is_some() || decoration)
                        && let Some(cache) = cache.as_deref_mut()
                        && let Ok(index) = active_entries.binary_search_by_key(
                            &static_local_index(pos, section_min_y),
                            |(index, _)| *index,
                        )
                        && (submission.is_some()
                            || matches!(kind, Kind::Sign { .. })
                            || active_entries[index].1.key.pose[1] != 0)
                    {
                        active_entries.remove(index);
                        cache.len -= 1;
                        cache.mark_section_dirty(section);
                        active_section_has_geometry = true;
                    }
                    if !cache_only
                        && !out_of_range
                        && let Some(submission) = submission
                        && self.is_dynamic_visible(scene, shapes, pos, state, kind, None)
                    {
                        submission.submit(pos, state, out, &|out| {
                            let base = Mat4::from_translation(camera_relative(pos, scene.camera));
                            let packed = scene.world.light(pos[0], pos[1], pos[2]);
                            self.render_one(
                                shapes_ref, scene, pos, kind, base, packed, lights, false, true,
                                out,
                            );
                        });
                    }
                    break 'draw;
                }
                if cache.is_none() {
                    let origin = camera_relative(pos, scene.camera);
                    let packed = scene.world.light(pos[0], pos[1], pos[2]);
                    if matches!(kind, Kind::Sign { .. }) && scene.texts.is_none() {
                        if !self.is_dynamic_visible(scene, shapes, pos, state, kind, None) {
                            break 'draw;
                        }
                        if options.signs {
                            if sign_texts_guard.is_none()
                                && let Ok(mut locked) = self.sign_texts.lock()
                            {
                                locked.sweep(scene.game_time);
                                sign_texts_guard = Some(locked);
                            }
                            if let Some(sign_cache) = sign_texts_guard.as_deref_mut() {
                                self.sign_text(
                                    shapes_ref, sign_cache, scene, pos, state, origin, packed,
                                    lights, out,
                                );
                            }
                        } else {
                            self.render_one(
                                shapes_ref,
                                scene,
                                pos,
                                kind,
                                Mat4::from_translation(origin),
                                packed,
                                lights,
                                false,
                                true,
                                out,
                            );
                        }
                        break 'draw;
                    }
                    if !self.is_dynamic_visible(scene, shapes, pos, state, kind, None) {
                        break 'draw;
                    }
                    let base = Mat4::from_translation(origin);
                    self.render_one(
                        shapes_ref, scene, pos, kind, base, packed, lights, false, true, out,
                    );
                    break 'draw;
                }
                let mut draw_cached_flag =
                    |out: &mut Vec<Vertex>, origin_and_light: Option<(Vec3, u8)>| {
                        if matches!(kind, Kind::Banner { .. })
                            && !still
                            && self.is_dynamic_visible(scene, shapes, pos, state, kind, None)
                        {
                            let (origin, packed) = origin_and_light.unwrap_or_else(|| {
                                let packed = scene.world.light(pos[0], pos[1], pos[2]);
                                (camera_relative(pos, scene.camera), packed)
                            });
                            instanced_flag = self.render_banner(
                                shapes_ref,
                                scene,
                                pos,
                                kind,
                                Mat4::from_translation(origin),
                                packed,
                                lights,
                                false,
                                true,
                                out,
                                banners.as_mut(),
                            );
                        }
                    };
                let local = static_local_index(pos, section_min_y);
                // Fast path for pass 2 of GPU static caching: entries already validated
                // in pass 1 for this exact frame skip chest_openness, anim, and key
                // validation completely (banners still read live light for their flag).
                if gpu_static
                    && !cache_only
                    && frame_stamp != 0
                    && active_section_has_geometry
                    && let Ok(index) = active_entries.binary_search_by_key(&local, |(i, _)| *i)
                    && active_entries[index].1.validated_frame == frame_stamp
                    && active_entries[index].1.key.state == state
                {
                    if !active_section_pushed_visible {
                        result.visible_sections.push(section);
                        active_section_pushed_visible = true;
                    }
                    draw_cached_flag(out, None);
                    break 'draw;
                }
                let current_section_revision = active_section_revision.unwrap_or_default();
                let chest_openness = (options.chests && matches!(kind, Kind::Chest { .. }))
                    .then(|| self.drawn_chest_openness(scene, pos, kind));
                if cache_only && section_revision.is_some() && active_section_revision.is_none() {
                    break 'draw;
                }
                if section_revision.is_some()
                    && active_section_has_geometry
                    && let Ok(index) = active_entries.binary_search_by_key(&local, |(i, _)| *i)
                    && self.cached_entry_is_current(
                        scene,
                        pos,
                        state,
                        kind,
                        options,
                        &active_entries[index].1,
                        current_section_revision,
                        chest_openness,
                    )
                {
                    let entry = &mut active_entries[index].1;
                    entry.used = scene.game_time;
                    entry.validated_frame = frame_stamp;
                    // Its text still matches: don't compare it again until a sign changes.
                    if let Some(source) = &mut entry.sign {
                        source.revision = scene.sign_revision;
                    }
                    if cache_only {
                        break 'draw;
                    }
                    if !active_section_pushed_visible {
                        result.visible_sections.push(section);
                        active_section_pushed_visible = true;
                    }
                    if !gpu_static {
                        result.stats.static_entities_drawn += 1;
                        let origin = camera_relative(pos, scene.camera);
                        append_translated(out, &entry.vertices, origin);
                    }
                    draw_cached_flag(out, None);
                    break 'draw;
                }
                if cache_only && chest_openness.is_some_and(|(open, _)| open != 0.0) {
                    if let Some(cache) = cache.as_deref_mut()
                        && let Ok(index) =
                            active_entries.binary_search_by_key(&local, |(index, _)| *index)
                    {
                        active_entries.remove(index);
                        cache.len -= 1;
                        cache.mark_section_dirty(section);
                        active_section_has_geometry = true;
                    }
                    break 'draw;
                }
                let origin = camera_relative(pos, scene.camera);
                let mut packed = scene.world.light(pos[0], pos[1], pos[2]);
                // A sign's text joins its section's buffer unless it changes every frame or
                // draws from font pages; then it stays with the CPU's text cache.
                let sign = matches!(kind, Kind::Sign { .. }) && scene.texts.is_none();
                let sign_retained = sign
                    && gpu_static
                    && options.signs
                    && cache.as_deref().is_some_and(|cache| {
                        cache.len < STATIC_GEOMETRY_MAX_ENTRIES
                            || active_entries
                                .binary_search_by_key(&local, |(index, _)| *index)
                                .is_ok()
                    })
                    && !scene.font.is_some_and(Font::world_text_pages)
                    && (scene.sign)(pos).is_some_and(|data| !sign_text_animated(data));
                if sign && !sign_retained {
                    if let Some(cache) = cache.as_deref_mut()
                        && let Ok(index) =
                            active_entries.binary_search_by_key(&local, |(index, _)| *index)
                    {
                        active_entries.remove(index);
                        cache.len -= 1;
                        cache.mark_section_dirty(section);
                        active_section_has_geometry = true;
                    }
                    if cache_only || !self.is_dynamic_visible(scene, shapes, pos, state, kind, None)
                    {
                        break 'draw;
                    }
                    if options.signs {
                        if sign_texts_guard.is_none()
                            && let Ok(mut locked) = self.sign_texts.lock()
                        {
                            locked.sweep(scene.game_time);
                            sign_texts_guard = Some(locked);
                        }
                        if let Some(sign_cache) = sign_texts_guard.as_deref_mut() {
                            self.sign_text(
                                shapes_ref, sign_cache, scene, pos, state, origin, packed, lights,
                                out,
                            );
                        }
                    } else {
                        self.render_one(
                            shapes_ref,
                            scene,
                            pos,
                            kind,
                            Mat4::from_translation(origin),
                            packed,
                            lights,
                            false,
                            true,
                            out,
                        );
                    }
                    break 'draw;
                }
                let mut pot_sherds = None;
                if let Some(cache) = cache.as_deref_mut()
                    && let Some(key) = self.static_key(
                        scene,
                        pos,
                        state,
                        kind,
                        options,
                        &mut packed,
                        chest_openness,
                        &mut pot_sherds,
                    )
                {
                    let slot = active_entries.binary_search_by_key(&local, |(index, _)| *index);
                    let entry = match slot {
                        Ok(index) => {
                            let snapshot_missing =
                                cache.section_geometry.get(&section).is_none_or(|geometry| {
                                    geometry.vertices.is_empty()
                                        && !active_entries[index].1.vertices.is_empty()
                                });
                            let cached = &mut active_entries[index].1;
                            let text_changed =
                                cached.sign.as_deref().zip((scene.sign)(pos)).is_some_and(
                                    |(source, data)| {
                                        source.glyphs != scene.glyphs || source.data != *data
                                    },
                                );
                            let key_changed = text_changed
                                || cached.key != key
                                || cached.atlas_revision != scene.atlas_revision;
                            if key_changed {
                                self.render_static_vertices(
                                    shapes_ref,
                                    scene,
                                    pos,
                                    kind,
                                    packed,
                                    lights,
                                    &mut cached.vertices,
                                );
                                cached.key = key;
                                cached.atlas_revision = scene.atlas_revision;
                            }
                            if sign && (text_changed || cached.sign.is_none()) {
                                cached.sign = sign_source(scene, pos);
                            } else if let Some(source) = &mut cached.sign {
                                source.revision = scene.sign_revision;
                            }
                            cached.pot_sherds = pot_sherds;
                            if key_changed || snapshot_missing {
                                cache.mark_section_dirty(section);
                                active_section_has_geometry = true;
                            }
                            cached.section_revision = current_section_revision;
                            cached.used = scene.game_time;
                            cached.validated_frame = frame_stamp;
                            cached
                        }
                        Err(_) if cache.len >= STATIC_GEOMETRY_MAX_ENTRIES => {
                            if cache_only {
                                break 'draw;
                            }
                            let base = Mat4::from_translation(origin);
                            self.render_one(
                                shapes_ref, scene, pos, kind, base, packed, lights, false, true,
                                out,
                            );
                            break 'draw;
                        }
                        Err(index) => {
                            let mut vertices = Vec::new();
                            self.render_static_vertices(
                                shapes_ref,
                                scene,
                                pos,
                                kind,
                                packed,
                                lights,
                                &mut vertices,
                            );
                            active_entries.insert(
                                index,
                                (
                                    local,
                                    StaticEntry {
                                        sign: sign.then(|| sign_source(scene, pos)).flatten(),
                                        key,
                                        pot_sherds,
                                        section_revision: current_section_revision,
                                        atlas_revision: scene.atlas_revision,
                                        used: scene.game_time,
                                        validated_frame: frame_stamp,
                                        vertices,
                                    },
                                ),
                            );
                            cache.len += 1;
                            cache.mark_section_dirty(section);
                            active_section_has_geometry = true;
                            &mut active_entries[index].1
                        }
                    };
                    if cache_only {
                        break 'draw;
                    }
                    if gpu_static && !active_section_pushed_visible {
                        result.visible_sections.push(section);
                        active_section_pushed_visible = true;
                    }
                    if !gpu_static {
                        result.stats.static_entities_drawn += 1;
                        append_translated(out, &entry.vertices, origin);
                    }
                    draw_cached_flag(out, Some((origin, packed)));
                    break 'draw;
                }
                if let Some(cache) = cache.as_deref_mut()
                    && let Ok(index) =
                        active_entries.binary_search_by_key(&local, |(index, _)| *index)
                {
                    active_entries.remove(index);
                    cache.len -= 1;
                    cache.mark_section_dirty(section);
                    active_section_has_geometry = true;
                }
                if cache_only {
                    break 'draw;
                }
                if !self.is_dynamic_visible(scene, shapes, pos, state, kind, chest_openness) {
                    break 'draw;
                }
                let base = Mat4::from_translation(origin);
                self.render_one(
                    shapes_ref, scene, pos, kind, base, packed, lights, false, true, out,
                );
            }
            after(pos, state, start, out);
            if (out.len() > start || instanced_flag) && !cache_only {
                result.stats.dynamic_entities_drawn += 1;
            }
        }
        if let (Some(cache), Some(section)) = (cache, active_section) {
            if active_entries.is_empty() {
                cache.sections.remove(&section);
                if cache.section_geometry.remove(&section).is_some() {
                    cache.published_dirty = true;
                }
            } else {
                cache.sections.insert(section, active_entries);
            }
        }
        result
    }
    fn render_static_vertices(
        &self,
        shapes: &BlockEntityShapes,
        scene: &Scene,
        pos: [i32; 3],
        kind: &Kind,
        packed: u8,
        lights: (Vec3, Vec3),
        vertices: &mut Vec<Vertex>,
    ) {
        vertices.clear();
        if matches!(kind, Kind::Banner { .. }) && !self.is_still(scene, pos) {
            self.render_banner_pole(
                shapes,
                scene,
                kind,
                Mat4::IDENTITY,
                packed,
                lights,
                vertices,
            );
        } else {
            self.render_one(
                shapes,
                scene,
                pos,
                kind,
                Mat4::IDENTITY,
                packed,
                lights,
                false,
                true,
                vertices,
            );
        }
    }
    fn is_still(&self, scene: &Scene, pos: [i32; 3]) -> bool {
        scene.simple_from != 0
            && self
                .distant
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .contains(&pos)
    }
    /// What a banner's cached geometry follows beyond its pole: nothing while it waves,
    /// its layers once it is still and the flag is cached too.
    fn banner_key_pose(&self, scene: &Scene, pos: [i32; 3]) -> [u32; 2] {
        if !self.is_still(scene, pos) {
            return [0; 2];
        }
        let mut layers = FxHasher::default();
        (scene.banner)(pos, &mut |texture, tint| {
            texture.hash(&mut layers);
            tint.hash(&mut layers);
        });
        // The second word marks a still banner, whose patterns blend.
        [layers.finish() as u32, 1]
    }
    /// The atlas coordinates and non-animated inputs that determine a static model.
    /// `packed` is raised to the brighter half for a closed double chest, just
    /// as `ChestRenderer` does before drawing either half.
    fn static_key(
        &self,
        scene: &Scene,
        pos: [i32; 3],
        state: u32,
        kind: &Kind,
        options: CacheOptions,
        packed: &mut u8,
        chest_openness: Option<(f32, Option<[i32; 3]>)>,
        pot_sherds: &mut Option<[Option<String>; 4]>,
    ) -> Option<StaticKey> {
        let mut sprite_rects = [None; 5];
        let mut sprite_count = 0;
        let mut pose = [0; 2];
        let mut has_fractional_alpha = false;
        let mut add_sprite = |texture: &str| {
            sprite_rects[usize::from(sprite_count)] = sprite_rect_key(scene, texture);
            has_fractional_alpha |= scene.translucent_sprites.contains(texture);
            sprite_count += 1;
        };
        match kind {
            Kind::Chest {
                block,
                texture,
                part,
                ..
            } if options.chests => {
                let (open, other) =
                    chest_openness.unwrap_or_else(|| self.drawn_chest_openness(scene, pos, kind));
                if open != 0.0 {
                    return None;
                }
                if let Some(other) = other {
                    let light = scene.world.light(other[0], other[1], other[2]);
                    *packed = (*packed >> 4).max(light >> 4) << 4 | (*packed & 15).max(light & 15);
                }
                let texture = if matches!(block.as_str(), "chest" | "trapped_chest")
                    && extended_christmas()
                {
                    match part {
                        ChestPart::Single => "entity/chest/christmas",
                        ChestPart::Left => "entity/chest/christmas_left",
                        ChestPart::Right => "entity/chest/christmas_right",
                    }
                } else {
                    *texture
                };
                add_sprite(texture);
            }
            Kind::Shulker { texture, .. } if options.shulker_boxes => {
                let (progress, old) = (scene.anim)(pos, AnimKind::Shulker).shulker;
                if progress != old {
                    return None;
                }
                pose[0] = progress.to_bits();
                add_sprite(texture);
            }
            Kind::Bell if options.bells => {
                if (scene.anim)(pos, AnimKind::Bell).bell_shake.is_some() {
                    return None;
                }
                add_sprite("entity/bell/bell_body");
            }
            Kind::Banner { .. } if options.banners => {
                // Only the stationary pole is cached; a waving flag keeps its
                // normal frame-by-frame wave and pattern draws.
                pose = self.banner_key_pose(scene, pos);
                add_sprite("entity/banner/banner_base");
            }
            Kind::DecoratedPot { .. } if options.decorated_pots => {
                let anim = (scene.anim)(pos, AnimKind::DecoratedPot);
                if anim
                    .wobble
                    .is_some_and(|(_, progress)| (0.0..=1.0).contains(&progress))
                {
                    return None;
                }
                add_sprite("entity/decorated_pot/decorated_pot_base");
                let patterns = self
                    .pot_patterns
                    .read()
                    .unwrap_or_else(PoisonError::into_inner);
                for item in &anim.sherds {
                    let texture = item
                        .as_ref()
                        .and_then(|item| patterns.get(item))
                        .map(String::as_str)
                        .unwrap_or("entity/decorated_pot/decorated_pot_side");
                    add_sprite(texture);
                }
                *pot_sherds = Some(anim.sherds);
            }
            Kind::CopperGolem { texture, .. } if options.copper_golem_statues => {
                add_sprite(texture);
            }
            // The text's own inputs are in [`SignSource`]; here, only the outline's distance.
            Kind::Sign { .. } if options.signs => {
                pose[0] = u32::from(
                    (scene.sign)(pos).is_some_and(|data| sign_outline_near(scene, pos, data)),
                );
            }
            _ => return None,
        }
        // Binary alpha is handled by fs_entity's discard. Fractional alpha
        // needs the ordinary blended entity pipeline, so leave that model
        // dynamic instead of paying for blending on every cached cutout.
        if has_fractional_alpha {
            return None;
        }
        Some(StaticKey {
            state,
            light: *packed,
            nether: scene.nether,
            pose,
            sprite_rects,
            sprite_count,
        })
    }
    /// A sign's text from the cache, laid out again when its data, light,
    /// state, outline, font, language or atlas changed.
    fn sign_text(
        &self,
        shapes: &BlockEntityShapes,
        cache: &mut SignTexts,
        scene: &Scene,
        pos: [i32; 3],
        state: u32,
        origin: Vec3,
        packed: u8,
        lights: (Vec3, Vec3),
        out: &mut Vec<Vertex>,
    ) {
        let Some(data) = (scene.sign)(pos) else {
            return;
        };
        let near = sign_outline_near(scene, pos, data);
        let now = scene.game_time;
        let glyphs = scene.glyphs;
        let atlas_revision = scene.atlas_revision;
        let sign_revision = scene.sign_revision;
        let signs = &mut cache.signs;
        let entry = match signs.entry(pos) {
            std::collections::hash_map::Entry::Occupied(mut occupied) => {
                let entry = occupied.get_mut();
                let data_unchanged =
                    entry.sign_revision.is_some() && entry.sign_revision == sign_revision;
                let changed = !data_unchanged && entry.data != *data;
                if (
                    entry.state,
                    entry.packed,
                    entry.near,
                    entry.glyphs,
                    entry.atlas_revision,
                ) != (state, packed, near, glyphs, atlas_revision)
                    || changed
                    || entry.animated
                {
                    entry.vertices.clear();
                    self.render_one(
                        shapes,
                        scene,
                        pos,
                        self.kind(state),
                        Mat4::IDENTITY,
                        packed,
                        lights,
                        false,
                        true,
                        &mut entry.vertices,
                    );
                    entry.state = state;
                    if changed {
                        entry.animated = sign_text_animated(data);
                        entry.data.clone_from(data);
                    }
                    entry.packed = packed;
                    entry.near = near;
                    entry.glyphs = glyphs;
                    entry.atlas_revision = atlas_revision;
                }
                entry.sign_revision = sign_revision;
                occupied.into_mut()
            }
            std::collections::hash_map::Entry::Vacant(vacant) => {
                let mut vertices = Vec::new();
                self.render_one(
                    shapes,
                    scene,
                    pos,
                    self.kind(state),
                    Mat4::IDENTITY,
                    packed,
                    lights,
                    false,
                    true,
                    &mut vertices,
                );
                vacant.insert(SignTextEntry {
                    animated: sign_text_animated(data),
                    state,
                    data: data.clone(),
                    packed,
                    near,
                    glyphs,
                    atlas_revision,
                    sign_revision,
                    used: now,
                    vertices,
                })
            }
        };
        entry.used = now;
        append_translated(out, &entry.vertices, origin);
    }
    /// One block entity at `pos` drawn under `base` with the given packed light
    /// (the parity fixture's entry point).
    pub fn render_block(
        &self,
        scene: &Scene,
        pos: [i32; 3],
        state: u32,
        base: Mat4,
        packed: u8,
        out: &mut Vec<Vertex>,
    ) {
        let kind = self.kind(state);
        let lights = diffuse_lights(scene.nether);
        let shapes = self.shapes();
        self.render_one(
            &shapes, scene, pos, kind, base, packed, lights, false, false, out,
        );
    }
    /// `TheEndGatewayBlockEntity.shouldRenderFace` for each face of the gateway
    /// at `pos`: the faces its portal is drawn on.
    pub fn gateway_faces(
        &self,
        world: &World,
        state: BlockStateId,
        pos: [i32; 3],
    ) -> Vec<Direction> {
        Direction::ALL
            .into_iter()
            .filter(|&d| {
                let [dx, dy, dz] = d.normal();
                let neighbor = world.block(pos[0] + dx, pos[1] + dy, pos[2] + dz);
                self.visibility.as_ref().is_none_or(|v| {
                    v.lock()
                        .map(|mut v| {
                            v.should_render_face(state, neighbor, d, true)
                                .unwrap_or(true)
                        })
                        .unwrap_or(true)
                })
            })
            .collect()
    }
    /// Whether this block state has a block-entity renderer here.
    pub fn renders(&self, state: u32) -> bool {
        !matches!(self.kind(state), Kind::None)
    }
    /// `submitCrumblingOverlay` of ChestRenderer.submit, BannerRenderer.submit,
    /// SkullBlockRenderer.submitSkull, ShulkerBoxRenderer.submit,
    /// BellRenderer.submit, LecternRenderer.submit (the book),
    /// CopperGolemStatueBlockRenderer.submit, ConduitRenderer.submit (the shell
    /// or cage) and EnchantTableRenderer.submit (the book): the model drawn
    /// again under the destroy stage.
    pub fn render_breaking(
        &self,
        scene: &Scene,
        pos: [i32; 3],
        state: u32,
        stage: crate::breaking::CrackSprite,
        out: &mut Vec<Vertex>,
    ) {
        if scene
            .submission_for(state)
            .is_some_and(|draw| !draw.draws_crack(pos))
        {
            return;
        }
        if !matches!(
            self.kind(state),
            Kind::Banner { .. }
                | Kind::Chest { .. }
                | Kind::Skull { .. }
                | Kind::Shulker { .. }
                | Kind::Bell
                | Kind::Lectern { .. }
                | Kind::CopperGolem { .. }
                | Kind::Conduit
                | Kind::EnchantingTable
        ) {
            return;
        }
        let origin = camera_relative(pos, scene.camera);
        let start = out.len();
        let shapes = self.shapes();
        self.render_one(
            &shapes,
            scene,
            pos,
            self.kind(state),
            Mat4::from_translation(origin),
            0xff,
            diffuse_lights(scene.nether),
            true,
            false,
            out,
        );
        entity_geometry(&mut out[start..], origin, stage);
    }
    /// `ChestRenderer.extractRenderState`'s openness for the chest of `state`
    /// at `pos`: `ChestBlock.combine` (`DoubleBlockCombiner.combineWithNeigbour`)
    /// pairs a double half with its neighbour only when that is the same
    /// block, the other half and faces the same way; `opennessCombiner` then
    /// takes the more open of both. Also returns the paired half's position.
    /// `lid` is `getOpenNess(partial)` at a position; non-chests give 0.
    pub fn chest_openness_of(
        &self,
        pos: [i32; 3],
        state: u32,
        block_at: &dyn Fn([i32; 3]) -> u32,
        lid: &dyn Fn([i32; 3]) -> f32,
    ) -> (f32, Option<[i32; 3]>) {
        self.chest_openness(pos, self.kind(state), block_at, lid)
    }
    fn drawn_chest_openness(
        &self,
        scene: &Scene,
        pos: [i32; 3],
        kind: &Kind,
    ) -> (f32, Option<[i32; 3]>) {
        // A ghost lid is closed. A real half still uses its server pair's events, even if
        // a ghost covers the half that received the event.
        let lid = if scene.world.ghost_at(pos).is_some() {
            &|_| 0.0
        } else {
            scene.lid
        };
        self.chest_openness(pos, kind, &|p| scene.world.block(p[0], p[1], p[2]).0, lid)
    }
    fn chest_openness(
        &self,
        pos: [i32; 3],
        kind: &Kind,
        block_at: &dyn Fn([i32; 3]) -> u32,
        lid: &dyn Fn([i32; 3]) -> f32,
    ) -> (f32, Option<[i32; 3]>) {
        let Kind::Chest {
            block,
            part,
            y_rot,
            double_with,
            ..
        } = kind
        else {
            return (0.0, None);
        };
        if pos == STANDALONE_POS {
            return (0.0, None);
        }
        let open = lid(pos);
        let Some(d) = double_with else {
            return (open, None);
        };
        let other = [pos[0] + d[0], pos[1] + d[1], pos[2] + d[2]];
        match self.kind(block_at(other)) {
            Kind::Chest {
                block: other_block,
                part: other_part,
                y_rot: other_y_rot,
                ..
            } if other_block == block
                && *other_part != ChestPart::Single
                && other_part != part
                && other_y_rot == y_rot =>
            {
                let other_open = lid(other);
                // The right half is the first.
                let open = if *part == ChestPart::Right {
                    block_entity_anim::combined_openness(open, Some(other_open))
                } else {
                    block_entity_anim::combined_openness(other_open, Some(open))
                };
                (open, Some(other))
            }
            _ => (open, None),
        }
    }
    /// The special model of `state` under `base` for a display or minecart.
    pub fn render_state(
        &self,
        scene: &Scene,
        state: u32,
        base: Mat4,
        packed: u8,
        out: &mut Vec<Vertex>,
    ) {
        let kind = self.kind(state);
        // EndCubeSpecialRenderer submits all six faces for the model and its outline.
        let portal = match kind {
            Kind::EndPortal => Some((end_portal_transform(base), END_PORTAL_LAYER)),
            Kind::EndGateway { .. } => Some((base, END_GATEWAY_LAYER)),
            _ => None,
        };
        if let Some((matrix, layer)) = portal {
            let first = out.len();
            portal_cube(matrix, &Direction::ALL, layer, out);
            if let Some(font) = scene.font {
                // The portal shader projects its textures, but the outline samples atlas alpha.
                let white = font.white();
                let uv = [(white.u0 + white.u1) * 0.5, (white.v0 + white.v1) * 0.5];
                for v in &mut out[first..] {
                    v.uv = uv;
                }
            }
            return;
        }
        if !matches!(kind, Kind::None) {
            let lights = diffuse_lights(scene.nether);
            let shapes = self.shapes();
            self.render_one(
                &shapes,
                scene,
                STANDALONE_POS,
                kind,
                base,
                packed,
                lights,
                false,
                false,
                out,
            );
        }
    }
    fn render_one(
        &self,
        shapes: &BlockEntityShapes,
        scene: &Scene,
        pos: [i32; 3],
        kind: &Kind,
        base: Mat4,
        packed: u8,
        lights: (Vec3, Vec3),
        crumbling: bool,
        world_aligned: bool,
        out: &mut Vec<Vertex>,
    ) {
        let sprite = |name: &str| scene.sprites.get(name).copied();
        let paint = |name: &str, tint: u32, packed: u8| {
            let rect = if crumbling {
                Some(Rect {
                    u0: 0.0,
                    v0: 0.0,
                    u1: 1.0,
                    v1: 1.0,
                    w: 16,
                    h: 16,
                })
            } else {
                sprite(name)
            };
            rect.map(|s| Paint {
                sprite: s,
                tint,
                light: vertex_light(packed),
                lights,
                glow: (!crumbling)
                    .then(|| scene.emissive.overlay(name).and_then(sprite))
                    .flatten(),
            })
        };
        let none = |_: &str, _: &mut [f32; 9]| {};
        match kind {
            Kind::None => {}
            Kind::Sign {
                hanging,
                wall,
                angle,
            } => {
                let Some(data) = (scene.sign)(pos) else {
                    return;
                };
                let s = Vec3::new(1.0, -1.0, 1.0);
                for (front, text) in [(true, &data.front), (false, &data.back)] {
                    if text.is_empty() {
                        continue;
                    }
                    let mut m = base;
                    if *hanging {
                        // HangingSignRenderer.textTransformation.
                        m *= Mat4::from_translation(Vec3::new(0.5, 0.9375, 0.5))
                            * Mat4::from_rotation_y((-angle).to_radians())
                            * Mat4::from_translation(Vec3::new(0.0, -0.3125, 0.0));
                        if !front {
                            m *= Mat4::from_rotation_y(PI);
                        }
                        m *= Mat4::from_translation(Vec3::new(0.0, -0.32, 0.073))
                            * Mat4::from_scale(s * 0.014_062_5);
                    } else {
                        // StandingSignRenderer.textTransformation.
                        m *= Mat4::from_translation(Vec3::splat(0.5))
                            * Mat4::from_rotation_y((-angle).to_radians());
                        if *wall {
                            m *= Mat4::from_translation(Vec3::new(0.0, -0.3125, -0.4375));
                        }
                        if !front {
                            m *= Mat4::from_rotation_y(PI);
                        }
                        m *= Mat4::from_translation(Vec3::new(0.0, 1.0 / 3.0, 0.046_666_667))
                            * Mat4::from_scale(s * 0.010_416_667);
                    }
                    let near = sign_text_near(scene, pos);
                    let calls = sign_text_calls(scene, data, text, m, packed, near);
                    match scene.texts {
                        Some(sink) => sink.borrow_mut().extend(calls),
                        None => calls.iter().for_each(|c| draw_text(scene, c, out)),
                    }
                }
            }
            Kind::Chest {
                block,
                texture,
                part,
                y_rot,
                ..
            } => {
                // ChestRenderer.getChestMaterial: normal and trapped chests use the christmas
                // sprites on 24-26 December. Copper and ender chests keep theirs.
                let texture = if matches!(block.as_str(), "chest" | "trapped_chest")
                    && extended_christmas()
                {
                    match part {
                        ChestPart::Single => "entity/chest/christmas",
                        ChestPart::Left => "entity/chest/christmas_left",
                        ChestPart::Right => "entity/chest/christmas_right",
                    }
                } else {
                    *texture
                };
                // Trapped and ender chests have models of their own when a `.jem` reshapes
                // them; copper chests have no CEM name and draw vanilla's chest.
                let shapes: &BlockEntityShapes =
                    if matches!(block.as_str(), "chest" | "trapped_chest" | "ender_chest") {
                        shapes
                    } else {
                        &self.vanilla
                    };
                let (own, chest) = match (block.as_str(), part) {
                    ("trapped_chest", ChestPart::Single) => ("trapped_chest", "chest"),
                    ("trapped_chest", ChestPart::Left) => {
                        ("trapped_chest_left", "double_chest_left")
                    }
                    ("trapped_chest", ChestPart::Right) => {
                        ("trapped_chest_right", "double_chest_right")
                    }
                    ("ender_chest", _) => ("ender_chest", "chest"),
                    (_, ChestPart::Single) => ("chest", "chest"),
                    (_, ChestPart::Left) => ("double_chest_left", "double_chest_left"),
                    (_, ChestPart::Right) => ("double_chest_right", "double_chest_right"),
                };
                let key = if shapes.models.contains_key(own) {
                    own
                } else {
                    chest
                };
                let texture = shapes.texture(key, texture, scene.sprites);
                let Some(model) = shapes.models.get(key) else {
                    return;
                };
                let (open, other) = self.drawn_chest_openness(scene, pos, kind);
                // BrightnessCombiner: the brighter of both halves, per channel.
                let mut packed = packed;
                if let Some(other) = other {
                    let l = scene.world.light(other[0], other[1], other[2]);
                    packed = (packed >> 4).max(l >> 4) << 4 | (packed & 15).max(l & 15);
                }
                if world_aligned && open == 0.0 {
                    if let (Some(paint), Some(closed)) = (
                        paint(texture, 0xFFFFFF, packed),
                        shapes.closed_chests.get(key),
                    ) {
                        let vertices = &closed[usize::from(scene.nether)][*y_rot as usize / 90];
                        let origin = base.w_axis.truncate();
                        let passes = std::iter::once((paint.sprite, paint.light))
                            .chain(paint.glow.map(|g| (g, FULL_BRIGHT)));
                        for (r, light) in passes {
                            out.extend(vertices.iter().map(|v| Vertex {
                                pos: (Vec3::from_array(v.pos) + origin).to_array(),
                                uv: [
                                    r.u0 + (r.u1 - r.u0) * v.uv[0],
                                    r.v0 + (r.v1 - r.v0) * v.uv[1],
                                ],
                                light,
                                ..*v
                            }));
                        }
                    }
                    return;
                }
                let m = base
                    * around(
                        Mat4::from_rotation_y((-y_rot).to_radians()),
                        Vec3::new(0.5, 0.0, 0.5),
                    );
                let lid = block_entity_anim::chest_lid_x_rot(open);
                let adjust = move |name: &str, p: &mut [f32; 9]| {
                    if name == "lid" || name == "lock" {
                        p[3] = lid;
                    }
                };
                if let Some(paint) = paint(texture, 0xFFFFFF, packed) {
                    draw_part(model, "root", m, &adjust, paint, out);
                }
            }
            Kind::Shulker { texture, facing } => {
                let (Some(model), Some(paint)) = (
                    shapes.models.get("shulker_box"),
                    paint(
                        shapes.texture("shulker_box", texture, scene.sprites),
                        0xFFFFFF,
                        packed,
                    ),
                ) else {
                    return;
                };
                // ShulkerBoxModel.setupAnim(getProgress(partial)): the lid rises and turns.
                let (progress, old) = (scene.anim)(pos, AnimKind::Shulker).shulker;
                let progress = old + scene.partial * (progress - old);
                if world_aligned
                    && !crumbling
                    && progress == 0.0
                    && lights == diffuse_lights(scene.nether)
                    && let Some(closed) = &shapes.closed_shulkers
                {
                    let vertices = &closed[usize::from(scene.nether)][shulker_facing_index(facing)];
                    let origin = base.w_axis.truncate();
                    let r = paint.sprite;
                    let du = r.u1 - r.u0;
                    let dv = r.v1 - r.v0;
                    if let Some(g) = paint.glow {
                        let gdu = g.u1 - g.u0;
                        let gdv = g.v1 - g.v0;
                        out.reserve(vertices.len() * 2);
                        for quad in vertices.as_chunks::<4>().0 {
                            for v in quad {
                                out.push(Vertex {
                                    pos: (Vec3::from_array(v.pos) + origin).to_array(),
                                    uv: [r.u0 + du * v.uv[0], r.v0 + dv * v.uv[1]],
                                    light: paint.light,
                                    ..*v
                                });
                            }
                            for v in quad {
                                out.push(Vertex {
                                    pos: (Vec3::from_array(v.pos) + origin).to_array(),
                                    uv: [g.u0 + gdu * v.uv[0], g.v0 + gdv * v.uv[1]],
                                    light: FULL_BRIGHT,
                                    ..*v
                                });
                            }
                        }
                    } else {
                        out.reserve(vertices.len());
                        out.extend(vertices.iter().map(|v| Vertex {
                            pos: (Vec3::from_array(v.pos) + origin).to_array(),
                            uv: [r.u0 + du * v.uv[0], r.v0 + dv * v.uv[1]],
                            light: paint.light,
                            ..*v
                        }));
                    }
                    return;
                }
                let m = base
                    * Mat4::from_translation(Vec3::splat(0.5))
                    * Mat4::from_scale(Vec3::splat(0.9995))
                    * Mat4::from_quat(direction_rotation(facing))
                    * Mat4::from_scale(Vec3::new(1.0, -1.0, -1.0))
                    * Mat4::from_translation(Vec3::new(0.0, -1.0, 0.0));
                let lid = move |name: &str, p: &mut [f32; 9]| {
                    if name == "lid" {
                        p[0] = 0.0;
                        p[1] = 24.0 - progress * 0.5 * 16.0;
                        p[2] = 0.0;
                        p[4] = 270.0 * progress * (PI / 180.0);
                    }
                };
                draw_part(model, "root", m, &lid, paint, out);
            }
            Kind::Banner { .. } => {
                self.render_banner(
                    shapes, scene, pos, kind, base, packed, lights, crumbling, false, out, None,
                );
            }
            Kind::Skull {
                kind,
                wall,
                segment,
                ..
            } => {
                let (model, texture) = match kind {
                    SkullType::Skeleton => ("skeleton_skull", "entity/skeleton/skeleton"),
                    SkullType::WitherSkeleton => {
                        ("wither_skeleton_skull", "entity/skeleton/wither_skeleton")
                    }
                    SkullType::Zombie => ("zombie_head", "entity/zombie/zombie"),
                    SkullType::Creeper => ("creeper_head", "entity/creeper/creeper"),
                    SkullType::Dragon => ("dragon_skull", "entity/enderdragon/dragon"),
                    SkullType::Piglin => ("piglin_head", "entity/piglin/piglin"),
                    SkullType::Player => ("player_head", "entity/player/slim/steve"),
                };
                // SkullBlockRenderer.getRenderType: the profile's skin when it
                // resolves, `SKIN_BY_TYPE` (steve) otherwise.
                let skin = if *kind == SkullType::Player {
                    (scene.skull)(pos)
                } else {
                    None
                };
                let has_profile = skin.is_some();
                // A `.jem` texture stands in for the default skin, not a profile's.
                let texture = skin
                    .as_deref()
                    .unwrap_or_else(|| shapes.texture(model, texture, scene.sprites));
                let (Some(model), Some(paint)) =
                    (shapes.models.get(model), paint(texture, 0xFFFFFF, packed))
                else {
                    return;
                };
                let m = match wall {
                    Some(facing) => {
                        let s = step(facing);
                        base * Mat4::from_translation(Vec3::new(
                            0.5 - s[0] as f32 * 0.25,
                            0.25,
                            0.5 - s[2] as f32 * 0.25,
                        )) * Mat4::from_rotation_y((-y_rot(opposite(facing))).to_radians())
                            * Mat4::from_scale(Vec3::new(-1.0, -1.0, 1.0))
                    }
                    None => {
                        base * Mat4::from_translation(Vec3::new(0.5, 0.0, 0.5))
                            * Mat4::from_rotation_y((-(f32::from(*segment) * 22.5)).to_radians())
                            * Mat4::from_scale(Vec3::new(-1.0, -1.0, 1.0))
                    }
                };
                // SkullBlockEntity.getAnimation: the dragon jaw and piglin ears
                // (DragonHeadModel / PiglinHeadModel use double-precision Math).
                let (animating, count) = (scene.anim)(pos, AnimKind::Skull).skull;
                let t = count as f32 + if animating { scene.partial } else { 0.0 };
                let anim = move |name: &str, p: &mut [f32; 9]| match name {
                    "jaw" => p[3] = (f64::from(t * PI * 0.2).sin() + 1.0) as f32 * 0.2,
                    "left_ear" => {
                        p[5] = -((f64::from(t * PI * 0.2 * 1.2).cos() + 2.5) as f32) * 0.2;
                    }
                    "right_ear" => p[5] = (f64::from(t * PI * 0.2).cos() + 2.5) as f32 * 0.2,
                    _ => {}
                };
                let start = out.len();
                draw_part(model, "root", m, &anim, paint, out);
                // `SkullBlockRenderer.resolveSkullRenderType`: a head with a profile takes
                // the player skin's `entityTranslucent` render type.
                if has_profile {
                    mark_oit(&mut out[start..]);
                }
            }
            Kind::Bell => {
                let (Some(model), Some(paint)) = (
                    shapes.models.get("bell"),
                    paint(
                        shapes.texture("bell", "entity/bell/bell_body", scene.sprites),
                        0xFFFFFF,
                        packed,
                    ),
                ) else {
                    return;
                };
                // BellModel.setupAnim(State(ticks + partial, shakeDirection)).
                let a = (scene.anim)(pos, AnimKind::Bell);
                let ticks = a.bell_ticks as f32 + scene.partial;
                let (mut x_rot, mut z_rot) = (0.0, 0.0);
                if let Some(dir) = a.bell_shake {
                    let base_rot = (ticks / PI).msin() / (4.0 + ticks / 3.0);
                    match dir {
                        "north" => x_rot = -base_rot,
                        "south" => x_rot = base_rot,
                        "east" => z_rot = -base_rot,
                        "west" => z_rot = base_rot,
                        _ => {}
                    }
                }
                let shake = move |name: &str, p: &mut [f32; 9]| {
                    if name == "bell_body" {
                        p[3] = x_rot;
                        p[5] = z_rot;
                    }
                };
                draw_part(model, "root", base, &shake, paint, out);
            }
            Kind::DecoratedPot { y_rot } => {
                let (Some(base_model), Some(sides)) = (
                    shapes.models.get("decorated_pot_base"),
                    shapes.models.get("decorated_pot_sides"),
                ) else {
                    return;
                };
                let a = (scene.anim)(pos, AnimKind::DecoratedPot);
                let mut m = base
                    * around(
                        Mat4::from_rotation_y((180.0 - y_rot).to_radians()),
                        Vec3::splat(0.5),
                    );
                // DecoratedPotRenderer.submit: the wobble tilts around the base centre.
                let pivot = Vec3::new(0.5, 0.0, 0.5);
                if let Some((positive, progress)) = a.wobble
                    && (0.0..=1.0).contains(&progress)
                {
                    if positive {
                        let delta = progress * (PI * 2.0);
                        let tilt_x = 1.5 * (delta.mcos() + 0.5) * (delta / 2.0).msin();
                        m *= around(Mat4::from_rotation_x(tilt_x * 0.015_625), pivot);
                        let tilt_z = delta.msin();
                        m *= around(Mat4::from_rotation_z(tilt_z * 0.015_625), pivot);
                    } else {
                        let turn = (progress * 3.0 * PI).msin() * 0.125;
                        let decay = 1.0 - progress;
                        m *= around(Mat4::from_rotation_y(turn * decay), pivot);
                    }
                }
                let first = out.len();
                let pot_base = "entity/decorated_pot/decorated_pot_base";
                let pot_base = shapes.texture("decorated_pot_base", pot_base, scene.sprites);
                if let Some(paint) = paint(pot_base, 0xFFFFFF, packed) {
                    draw_part(base_model, "root", m, &none, paint, out);
                }
                // PotDecorations (back, left, right, front); items without a pattern use the blank
                // side (a `.jem`'s texture, if any).
                let blank = "entity/decorated_pot/decorated_pot_side";
                let blank = shapes.texture("decorated_pot_sides", blank, scene.sprites);
                let patterns = self
                    .pot_patterns
                    .read()
                    .unwrap_or_else(PoisonError::into_inner);
                for (side, item) in ["back", "left", "right", "front"].iter().zip(&a.sherds) {
                    let texture = item
                        .as_ref()
                        .and_then(|i| patterns.get(i))
                        .map_or(blank, String::as_str);
                    if let (Some(part), Some(paint)) =
                        (sides.child(side), paint(texture, 0xFFFFFF, packed))
                    {
                        draw_part(part, side, m, &none, paint, out);
                    }
                }
                // `DecoratedPotRenderer` submits every part with `entitySolid`, which culls
                // back faces: the flat `top` and `bottom` planes show one side each (#15322).
                for vertex in &mut out[first..] {
                    vertex.normal = cull_back(vertex.normal);
                }
            }
            Kind::EndPortal => {
                // TheEndPortalBlockEntity.shouldRenderFace keeps the two Y faces.
                portal_cube(
                    end_portal_transform(base),
                    &[Direction::Down, Direction::Up],
                    END_PORTAL_LAYER,
                    out,
                );
            }
            Kind::EndGateway { state } => {
                let anim = (scene.anim)(pos, AnimKind::Gateway);
                let b = gateway_beam(anim.gateway, scene.partial, scene.max_y, scene.game_time);
                if b.height > 0
                    && let Some(s) = sprite("entity/end_portal/end_gateway_beam")
                {
                    beam(
                        base,
                        BeamShape {
                            scale: b.scale,
                            time: b.animation_time,
                            start: -b.height,
                            height: b.height * 2,
                            color: b.color,
                            solid_radius: 0.15,
                            glow_radius: 0.175,
                        },
                        s,
                        out,
                    );
                }
                // AbstractEndPortalRenderer.extractRenderState.
                let faces = self.gateway_faces(scene.world, BlockStateId(*state), pos);
                portal_cube(base, &faces, END_GATEWAY_LAYER, out);
            }
            Kind::Conduit => {
                // HDR output: the conduit shines, not its crumbling overlay.
                let start = out.len();
                let shine = |out: &mut Vec<Vertex>| {
                    if !crumbling {
                        for v in &mut out[start..] {
                            v.layer |= u32::from(crate::mesher::BRIGHT) << 16;
                        }
                    }
                };
                let (ticks, active, hunting, raw_rotation) =
                    (scene.anim)(pos, AnimKind::Conduit).conduit;
                // ConduitRenderer.extractRenderState.
                let rotation = (raw_rotation + if active { scene.partial } else { 0.0 }) * -0.0375;
                let tex = |key: &str, name: &str| {
                    paint(shapes.texture(key, name, scene.sprites), 0xFFFFFF, packed)
                };
                if !active {
                    let (Some(model), Some(paint)) = (
                        shapes.models.get("conduit_shell"),
                        tex("conduit_shell", "entity/conduit/base"),
                    ) else {
                        return;
                    };
                    let m = base
                        * Mat4::from_translation(Vec3::splat(0.5))
                        * Mat4::from_rotation_y(rotation.to_radians());
                    draw_part(model, "root", m, &none, paint, out);
                    shine(out);
                    return;
                }
                let anim_time = ticks as f32 + scene.partial;
                let phase = ticks / 66 % 3;
                let degrees = rotation * (180.0 / PI);
                let hh = (anim_time * 0.1).msin() / 2.0 + 0.5;
                let hh = hh * hh + hh;
                let lift = Vec3::new(0.5, 0.3 + hh * 0.2, 0.5);
                if let (Some(model), Some(paint)) = (
                    shapes.models.get("conduit_cage"),
                    tex("conduit_cage", "entity/conduit/cage"),
                ) {
                    let axis = Vec3::new(0.5, 1.0, 0.5).normalize();
                    let m = base
                        * Mat4::from_translation(lift)
                        * Mat4::from_quat(Quat::from_axis_angle(axis, degrees * (PI / 180.0)));
                    draw_part(model, "root", m, &none, paint, out);
                }
                // The crumbling overlay covers the shell and the cage only.
                if crumbling {
                    return;
                }
                let wind = if phase == 1 {
                    "entity/conduit/wind_vertical"
                } else {
                    "entity/conduit/wind"
                };
                if let (Some(model), Some(paint)) =
                    (shapes.models.get("conduit_wind"), tex("conduit_wind", wind))
                {
                    let turn = match phase {
                        1 => Mat4::from_rotation_x(PI / 2.0),
                        2 => Mat4::from_rotation_z(PI / 2.0),
                        _ => Mat4::IDENTITY,
                    };
                    let center = base * Mat4::from_translation(Vec3::splat(0.5));
                    draw_part(model, "root", center * turn, &none, paint, out);
                    let inner = center
                        * Mat4::from_scale(Vec3::splat(0.875))
                        * Mat4::from_quat(Quat::from_euler(glam::EulerRot::XYZ, PI, 0.0, PI));
                    draw_part(model, "root", inner, &none, paint, out);
                }
                let eye = if hunting {
                    "entity/conduit/open_eye"
                } else {
                    "entity/conduit/closed_eye"
                };
                if let (Some(model), Some(paint)) =
                    (shapes.models.get("conduit_eye"), tex("conduit_eye", eye))
                {
                    let m = base
                        * Mat4::from_translation(lift)
                        * Mat4::from_scale(Vec3::splat(0.5))
                        * Mat4::from_quat(scene.orientation)
                        * Mat4::from_quat(Quat::from_rotation_z(PI) * Quat::from_rotation_y(PI))
                        * Mat4::from_scale(Vec3::splat(1.333_333_4));
                    draw_part(model, "root", m, &none, paint, out);
                }
                shine(out);
            }
            Kind::EnchantingTable => {
                let book = "entity/enchantment/enchanting_table_book";
                let (Some(model), Some(paint)) = (
                    shapes.models.get("book"),
                    paint(
                        shapes.texture("book", book, scene.sprites),
                        0xFFFFFF,
                        packed,
                    ),
                ) else {
                    return;
                };
                // EnchantTableRenderer.extractRenderState and submit.
                let b = (scene.anim)(pos, AnimKind::Book).book.render(scene.partial);
                let m = base
                    * Mat4::from_translation(Vec3::new(0.5, 0.75, 0.5))
                    * Mat4::from_translation(Vec3::new(
                        0.0,
                        0.1 + (b.time * 0.1).msin() * 0.01,
                        0.0,
                    ))
                    * Mat4::from_rotation_y(-b.y_rot)
                    * Mat4::from_rotation_z(80f32.to_radians());
                let (openness, ff1, ff2) = (b.openness, b.page_flip1, b.page_flip2);
                draw_part(model, "root", m, &book_pose(openness, ff1, ff2), paint, out);
            }
            Kind::Lectern { y_rot } => {
                // Its own `.jem`'s book, else the enchanting table's.
                let key = if shapes.models.contains_key("lectern_book") {
                    "lectern_book"
                } else {
                    "book"
                };
                let book = "entity/enchantment/enchanting_table_book";
                let (Some(model), Some(paint)) = (
                    shapes.models.get(key),
                    paint(shapes.texture(key, book, scene.sprites), 0xFFFFFF, packed),
                ) else {
                    return;
                };
                let m = base
                    * Mat4::from_translation(Vec3::new(0.5, 1.0625, 0.5))
                    * Mat4::from_rotation_y((-y_rot).to_radians())
                    * Mat4::from_rotation_z(67.5f32.to_radians())
                    * Mat4::from_translation(Vec3::new(0.0, -0.125, 0.0));
                // LecternRenderer.BOOK_STATE = forAnimation(0, 0.1, 0.9, 1.2).
                draw_part(
                    model,
                    "root",
                    m,
                    &book_pose(1.25 * 1.2, 0.1, 0.9),
                    paint,
                    out,
                );
            }
            Kind::CopperGolem {
                texture,
                pose,
                facing,
            } => {
                let key = match *pose {
                    "running" => "copper_golem_running",
                    "sitting" => "copper_golem_sitting",
                    "star" => "copper_golem_star",
                    _ => "copper_golem",
                };
                let (Some(model), Some(paint)) =
                    (shapes.models.get(key), paint(texture, 0xFFFFFF, packed))
                else {
                    return;
                };
                let m = base
                    * Mat4::from_translation(Vec3::new(0.5, 0.0, 0.5))
                    * Mat4::from_rotation_y((-y_rot(opposite(facing))).to_radians());
                // CopperGolemStatueModel.setupAnim: root.y = 0, root.zRot = PI.
                let statue = |name: &str, p: &mut [f32; 9]| {
                    if name == "root" {
                        p[1] = 0.0;
                        p[5] = PI;
                    }
                };
                draw_part(model, "root", m, &statue, paint, out);
            }
        }
    }
    fn banner_parts<'a>(
        shapes: &'a BlockEntityShapes,
        kind: &Kind,
        base: Mat4,
    ) -> Option<(
        &'a ModelPart,
        &'a ModelPart,
        Mat4,
        &'static str,
        &'static str,
    )> {
        let Kind::Banner { wall, angle, .. } = kind else {
            return None;
        };
        let (main_key, flag_key) = if *wall {
            ("wall_banner", "wall_banner_flag")
        } else {
            ("standing_banner", "standing_banner_flag")
        };
        let (main, flag) = (shapes.models.get(main_key)?, shapes.models.get(flag_key)?);
        let transform = base
            * Mat4::from_translation(Vec3::new(0.5, 0.0, 0.5))
            * Mat4::from_rotation_y((-angle).to_radians())
            * Mat4::from_scale(Vec3::new(2.0 / 3.0, -2.0 / 3.0, -2.0 / 3.0));
        Some((main, flag, transform, main_key, flag_key))
    }
    fn render_banner_pole(
        &self,
        shapes: &BlockEntityShapes,
        scene: &Scene,
        kind: &Kind,
        base: Mat4,
        packed: u8,
        lights: (Vec3, Vec3),
        out: &mut Vec<Vertex>,
    ) {
        let Some((main, _, transform, main_key, _)) = Self::banner_parts(shapes, kind, base) else {
            return;
        };
        let texture = shapes.texture(main_key, "entity/banner/banner_base", scene.sprites);
        let Some(sprite) = scene.sprites.get(texture).copied() else {
            return;
        };
        let paint = Paint {
            sprite,
            tint: 0xFFFFFF,
            light: vertex_light(packed),
            lights,
            glow: scene
                .emissive
                .overlay(texture)
                .and_then(|name| scene.sprites.get(name).copied()),
        };
        let none = |_: &str, _: &mut [f32; 9]| {};
        draw_part(main, "root", transform, &none, paint, out);
    }
    fn render_banner(
        &self,
        shapes: &BlockEntityShapes,
        scene: &Scene,
        pos: [i32; 3],
        kind: &Kind,
        base: Mat4,
        packed: u8,
        lights: (Vec3, Vec3),
        crumbling: bool,
        skip_pole: bool,
        out: &mut Vec<Vertex>,
        mut banners: Option<&mut BannerDraws<'_>>,
    ) -> bool {
        let Kind::Banner { color, wall, .. } = kind else {
            return false;
        };
        let Some((main, flag, transform, main_key, flag_key)) =
            Self::banner_parts(shapes, kind, base)
        else {
            return false;
        };
        let phase = if pos == STANDALONE_POS {
            0.0
        } else if self.is_still(scene, pos) {
            // The middle of the wave.
            0.25
        } else {
            ((i64::from(pos[0]) * 7
                + i64::from(pos[1]) * 9
                + i64::from(pos[2]) * 13
                + scene.game_time)
                .rem_euclid(100) as f32
                + scene.partial)
                / 100.0
        };
        let wave = move |name: &str, p: &mut [f32; 9]| {
            if name == "flag" {
                p[3] = (-0.0125 + 0.01 * (2.0 * PI * phase).mcos()) * PI;
            }
        };
        let paint = |texture: &str, tint: u32| {
            let sprite = if crumbling {
                Some(Rect {
                    u0: 0.0,
                    v0: 0.0,
                    u1: 1.0,
                    v1: 1.0,
                    w: 16,
                    h: 16,
                })
            } else {
                scene.sprites.get(texture).copied()
            };
            sprite.map(|sprite| Paint {
                sprite,
                tint,
                light: vertex_light(packed),
                lights,
                glow: (!crumbling)
                    .then(|| {
                        scene
                            .emissive
                            .overlay(texture)
                            .and_then(|name| scene.sprites.get(name).copied())
                    })
                    .flatten(),
            })
        };
        let banner_base = "entity/banner/banner_base";
        let main_texture = shapes.texture(main_key, banner_base, scene.sprites);
        let flag_texture = shapes.texture(flag_key, banner_base, scene.sprites);
        if !skip_pole && let Some(paint) = paint(main_texture, 0xFFFFFF) {
            let none = |_: &str, _: &mut [f32; 9]| {};
            draw_part(main, "root", transform, &none, paint, out);
        }
        let baked = is_baked_lights(lights);
        // The one waving part of the standing and wall models. A custom
        // hierarchy or non-uniform scale needs the full normal calculation.
        let pose = banners.as_mut().and_then(|draws| {
            let [(name, part)] = flag.children.as_slice() else {
                return None;
            };
            if baked
                || !flag.polygons.is_empty()
                || name != "flag"
                || !part.children.is_empty()
                || flag.pose[6..] != [1.0; 3]
                || part.pose[6..] != [1.0; 3]
            {
                return None;
            }
            let mut p = part.pose;
            wave(name, &mut p);
            draws.pose(
                *wall,
                &part.polygons,
                part_transform(part_transform(transform, flag.pose), p),
            )
        });
        let mut instanced = false;
        let mut flag_quads = None;
        let mut emit = |paint: Paint, out: &mut Vec<Vertex>| {
            // An emissive overlay is interleaved face by face.
            if paint.glow.is_none()
                && let (Some(draws), Some(pose)) = (banners.as_mut(), pose)
                && draws.layer(
                    out.len(),
                    pose,
                    paint.sprite,
                    pack_color(paint.tint, 255, 1.0),
                    paint.light,
                )
            {
                instanced = true;
            } else {
                let quads = flag_quads.get_or_insert_with(|| {
                    collect_flag_quads(flag, transform, &wave, lights, baked)
                });
                emit_flag_layer(quads, paint, baked, out);
            }
        };
        if let Some(paint) = paint(flag_texture, 0xFFFFFF) {
            emit(paint, out);
        }
        if crumbling {
            return instanced;
        }
        // The base colour and the patterns: `RenderTypes.bannerPattern`, which blends.
        let patterns = out.len();
        if let Some(paint) = paint("entity/banner/base", *color) {
            emit(paint, out);
        }
        let mut pattern_count = 0usize;
        (scene.banner)(pos, &mut |texture, tint| {
            if pattern_count >= 16 {
                return;
            }
            pattern_count += 1;
            if let Some(paint) = paint(texture, tint) {
                emit(paint, out);
            }
        });
        for v in &mut out[patterns..] {
            v.layer |= crate::gfx::BANNER_PATTERN;
        }
        instanced
    }
}

/// `BeaconRenderer.submit`: for each beam section (ARGB colour, height) the
/// rotating solid beam and its translucent glow, the last section 2048
/// blocks tall. `origin` is the beacon block's corner relative to the camera,
/// `time` the animation time (game time mod 40 plus partial tick) and `scale`
/// the radius scale.
pub fn beacon_beam(
    origin: Vec3,
    sections: &[(u32, i32)],
    time: f32,
    scale: f32,
    s: Rect,
    out: &mut Vec<Vertex>,
) {
    let base = Mat4::from_translation(origin);
    let mut start = 0i32;
    for (i, &(color, height)) in sections.iter().enumerate() {
        let height = if i == sections.len() - 1 {
            2048
        } else {
            height
        };
        let shape = BeamShape {
            scale: 1.0,
            time,
            start,
            height,
            color,
            solid_radius: 0.2 * scale,
            glow_radius: 0.25 * scale,
        };
        beam(base, shape, s, out);
        start += height;
    }
}
/// The arguments of `BeaconRenderer.submitBeaconBeam`.
pub struct BeamShape {
    /// Scales the v range (End gateways shrink and grow their beam with it).
    pub scale: f32,
    /// Animation time: game time mod 40 plus the partial tick.
    pub time: f32,
    pub start: i32,
    pub height: i32,
    /// RGB.
    pub color: u32,
    pub solid_radius: f32,
    pub glow_radius: f32,
}
/// `BeaconRenderer.submitBeaconBeam` under `base` (the block's corner): the
/// rotating solid beam and its translucent glow. The sprite's v range rides
/// in the light bytes (the entity shader wraps v for layer 6).
pub fn beam(base: Mat4, b: BeamShape, s: Rect, out: &mut Vec<Vertex>) {
    beam_at(base, Vec3::new(0.5, 0.0, 0.5), b, s, out);
}

/// One frame's directions, face order and scrolling UVs for the instanced beam.
/// Keep the centre at zero so scaling a direction never has to undo a translation.
pub(crate) fn unit_beam(time: f32, sprite: Rect) -> Vec<Vertex> {
    let mut vertices = Vec::with_capacity(32);
    beam_at(
        Mat4::IDENTITY,
        Vec3::ZERO,
        BeamShape {
            scale: 1.0,
            time,
            start: 0,
            height: 1,
            color: 0xffffff,
            solid_radius: 1.0,
            glow_radius: 1.0,
        },
        sprite,
        &mut vertices,
    );
    vertices
}

fn beam_at(base: Mat4, center: Vec3, b: BeamShape, s: Rect, out: &mut Vec<Vertex>) {
    let q = |v: f32| (v * 65535.0).round().clamp(0.0, 65535.0) as u32;
    let wrap = q(s.v0) | q(s.v1 - s.v0) << 16;
    let color = b.color;
    let end = b.start + b.height;
    let scroll = if b.height < 0 { b.time } else { -b.time };
    let v_off = frac(scroll * 0.2 - (scroll * 0.1).floor());
    let abgr =
        |a: u32| a << 24 | (color & 255) << 16 | (color >> 8 & 255) << 8 | (color >> 16 & 255);
    // Solid beam, rotated with time.
    let r = b.solid_radius;
    let rot = glam::Mat3::from_rotation_y((b.time * 2.25 - 45.0).to_radians());
    let corners = [
        rot * Vec3::new(0.0, 0.0, r),
        rot * Vec3::new(r, 0.0, 0.0),
        rot * Vec3::new(-r, 0.0, 0.0),
        rot * Vec3::new(0.0, 0.0, -r),
    ];
    let v2 = -1.0 + v_off;
    let v1 = b.height as f32 * b.scale * (0.5 / r) + v2;
    let part = BeamPart {
        base,
        center,
        start: b.start,
        end,
        s,
        wrap,
    };
    part.emit(out, corners, [v1, v2], abgr(255), 6);
    // Glow, translucent.
    let g = b.glow_radius;
    let corners = [
        Vec3::new(-g, 0.0, -g),
        Vec3::new(g, 0.0, -g),
        Vec3::new(-g, 0.0, g),
        Vec3::new(g, 0.0, g),
    ];
    let v1 = b.height as f32 * b.scale + v2;
    // RenderTypes.beaconBeam only supplies OIT_BEACON_BEAM for the glow.
    // Leave the core in the ordinary depth-writing pass.
    part.emit(out, corners, [v1, v2], abgr(32), 6 | crate::gfx::OIT_ENTITY);
}
struct BeamPart {
    base: Mat4,
    center: Vec3,
    start: i32,
    end: i32,
    s: Rect,
    wrap: u32,
}
impl BeamPart {
    /// `BeaconRenderer.renderPart`: four quads between the corners (wn, en, ws, es).
    fn emit(
        &self,
        out: &mut Vec<Vertex>,
        [wn, en, ws, es]: [Vec3; 4],
        [v1, v2]: [f32; 2],
        color: u32,
        layer: u32,
    ) {
        let s = self.s;
        for (a, b) in [(wn, en), (es, ws), (en, es), (ws, wn)] {
            let at = |c: Vec3, y: i32| {
                self.base
                    .transform_point3(self.center + c + Vec3::new(0.0, y as f32, 0.0))
            };
            for (p, uv) in [
                (at(a, self.end), [s.u1, v1]),
                (at(a, self.start), [s.u1, v2]),
                (at(b, self.start), [s.u0, v2]),
                (at(b, self.end), [s.u0, v1]),
            ] {
                out.push(Vertex {
                    // The beacon beam render types keep the default back-face culling: seen
                    // from inside a beam, its walls must not show.
                    normal: CULL_BACK,
                    pos: p.to_array(),
                    uv,
                    layer,
                    color,
                    light: self.wrap,

                    glint_uv: [0.0, 0.0],
                });
            }
        }
    }
}

/// `EndGatewayRenderState`'s beam fields (zero when there is no beam).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GatewayBeam {
    pub height: i32,
    pub scale: f32,
    pub color: u32,
    pub animation_time: f32,
}

/// `TheEndGatewayRenderer.extractRenderState` from the block entity's age and
/// teleport cooldown, at `partial`, for a level whose top is `max_y`.
pub fn gateway_beam(
    (age, cooldown): (i64, i32),
    partial: f32,
    max_y: i32,
    game_time: i64,
) -> GatewayBeam {
    let spawning = age < 200;
    if !spawning && cooldown <= 0 {
        return GatewayBeam::default();
    }
    let percent = if spawning {
        ((age as f32 + partial) / 200.0).clamp(0.0, 1.0)
    } else {
        1.0 - ((cooldown as f32 - partial) / 40.0).clamp(0.0, 1.0)
    };
    let distance = if spawning { f64::from(max_y) } else { 50.0 };
    let scale = trig::sin(f64::from(percent * PI));
    GatewayBeam {
        height: (f64::from(scale) * distance).floor() as i32,
        scale,
        // DyeColor.MAGENTA / PURPLE getTextureDiffuseColor.
        color: if spawning { 0xFFC7_4EBD } else { 0xFF89_32B8 },
        animation_time: game_time.rem_euclid(40) as f32 + partial,
    }
}

/// Entity-shader layers for `rendertype_end_portal`: end portals draw 15
/// layers of `end_portal.png` over `end_sky.png`, End gateways 16.
pub const END_PORTAL_LAYER: u32 = 9;
pub const END_GATEWAY_LAYER: u32 = 10;
/// `TheEndPortalRenderer.TRANSFORMATION`: the slab from y=6/16 to y=12/16.
fn end_portal_transform(base: Mat4) -> Mat4 {
    base * Mat4::from_translation(Vec3::new(0.0, 0.375, 0.0))
        * Mat4::from_scale(Vec3::new(1.0, 0.375, 1.0))
}

/// `AbstractEndPortalRenderer.FACES`: the unit cube's corners for each face
/// (`Direction` order) in `FaceInfo` vertex order.
#[rustfmt::skip]
const PORTAL_FACES: [[[f32; 3]; 4]; 6] = [
    [[0.0, 0.0, 1.0], [0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 0.0, 1.0]],
    [[0.0, 1.0, 0.0], [0.0, 1.0, 1.0], [1.0, 1.0, 1.0], [1.0, 1.0, 0.0]],
    [[1.0, 1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
    [[0.0, 1.0, 1.0], [0.0, 0.0, 1.0], [1.0, 0.0, 1.0], [1.0, 1.0, 1.0]],
    [[0.0, 1.0, 0.0], [0.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 1.0]],
    [[1.0, 1.0, 1.0], [1.0, 0.0, 1.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0]],
];
/// `AbstractEndPortalRenderer.submitCube`: outward-facing quads with projected
/// textures. `rendertype_end_portal` culls back faces.
fn portal_cube(m: Mat4, faces: &[Direction], layer: u32, out: &mut Vec<Vertex>) {
    for &d in faces {
        for c in PORTAL_FACES[d as usize] {
            out.push(Vertex {
                normal: CULL_BACK,
                pos: m.transform_point3(Vec3::from(c)).to_array(),
                uv: [0.0; 2],
                layer,
                color: 0,
                light: 0,
                glint_uv: [0.0, 0.0],
            });
        }
    }
}

#[cfg(test)]
#[derive(Default)]
struct SceneDefaults {
    emissive: horizon_optifine::emissive::Emissive,
    translucent_sprites: HashSet<String>,
}

#[cfg(test)]
impl SceneDefaults {
    fn scene<'a>(&'a self, world: &'a World, sprites: &'a HashMap<String, Rect>) -> Scene<'a> {
        Scene {
            camera: DVec3::new(2.25, 64.5, -3.75),
            spyglass_outline: false,
            orientation: Quat::IDENTITY,
            anim: &|_, _| BlockAnim::default(),
            texts: None,
            partial: 1.0,
            game_time: 0,
            max_y: 320,
            world,
            sprites,
            emissive: &self.emissive,
            translucent_sprites: &self.translucent_sprites,
            atlas_revision: 1,
            nether: false,
            lid: &|_| 0.0,
            sign: &|_| None,
            sign_revision: None,
            banner: &|_, _| {},
            skull: &|_| None,
            glyph: &|_| Glyph::default(),
            glyphs: (0, 0),
            font: None,
            dynamic_visible: None,
            submission: None,
            simple_from: 0,
        }
    }

    fn sign_scene<'a>(
        &'a self,
        world: &'a World,
        sprites: &'a HashMap<String, Rect>,
        glyph: &'a dyn Fn(char) -> Glyph,
    ) -> Scene<'a> {
        Scene {
            camera: DVec3::ZERO,
            partial: 0.0,
            glyph,
            ..self.scene(world, sprites)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assets::Assets;
    use crate::block_entity_cem::tests::chest;
    use horizon_core::nbt::Tag;

    #[test]
    #[ignore = "daily"]
    fn entity_block_particles_and_breaking_use_exported_models() -> Result<()> {
        use crate::{models::catalog::StateModels, sprites::Sprites};
        use horizon_world::{DATA_VERSION, chunk::BlockState};
        let root = std::path::PathBuf::from(
            std::env::var_os("HORIZON_TEST_RESOURCES").expect("HORIZON_TEST_RESOURCES"),
        );
        let names = [
            "white_banner",
            "white_wall_banner",
            "chest",
            "trapped_chest",
            "ender_chest",
            "copper_chest",
        ];
        let mut facts: std::collections::BTreeMap<String, Value> =
            serde_json::from_slice(&std::fs::read(root.join("model-states.json"))?)?;
        let states = names.map(|name| {
            let name = format!("minecraft:{name}");
            let mut first = facts[&name]["states"][0].clone();
            if first.get("type").is_some() {
                first["type"] = serde_json::json!("single");
            }
            facts.get_mut(&name).unwrap()["states"] = serde_json::json!([first.clone()]);
            BlockState {
                name,
                properties: serde_json::from_value(first).unwrap(),
            }
            .to_nbt()
        });
        let registry = BlockRegistry::from_nbt(&Tag::compound([
            ("DataVersion", Tag::Int(DATA_VERSION)),
            ("states", Tag::List(states.into())),
            (
                "defaults",
                Tag::compound(names.iter().enumerate().map(|(id, name)| {
                    (
                        horizon_core::nbt::JavaString::from(format!("minecraft:{name}").as_str()),
                        Tag::Int(id as i32),
                    )
                })),
            ),
        ]))?;
        let mut sprites = Sprites::default();
        let catalog = StateModels::from_facts(
            &horizon_assets::resource_source::ResourceSource::directory(root.to_path_buf()),
            &registry,
            &names,
            &mut sprites,
            &facts,
        )?;
        for (id, name) in names.iter().enumerate() {
            let models = catalog.collect(
                BlockStateId(id as u32),
                horizon_core::position::BlockPos::default(),
            )?;
            assert!(models.iter().all(|(_, model)| model.faces.is_empty()));
            let particle = match *name {
                "ender_chest" => "minecraft:block/obsidian",
                "copper_chest" => "minecraft:block/copper_block",
                _ => "minecraft:block/oak_planks",
            };
            assert_eq!(models[0].1.particle, Some(sprites.layers[particle]));
        }
        let all: Value = serde_json::from_slice(&std::fs::read(root.join("entity-models.json"))?)?;
        let renderer = BlockEntityRenderer::new(
            MODELS
                .iter()
                .filter_map(|(key, layer)| all.get(*layer).map(|v| (*key, ModelPart::parse(v))))
                .collect(),
            &registry,
        );
        let world = World::new(BlockStateId(0), 1);
        let base_sprites = [
            "entity/banner/banner_base",
            "entity/chest/normal",
            "entity/chest/trapped",
            "entity/chest/ender",
            "entity/chest/copper",
        ]
        .into_iter()
        .map(|name| {
            (
                name.to_owned(),
                Rect {
                    u0: 0.25,
                    v0: 0.125,
                    u1: 0.375,
                    v1: 0.25,
                    w: 16,
                    h: 16,
                },
            )
        })
        .collect();
        let cache_open = std::cell::Cell::new(0.0);
        let cache_lid = |_| cache_open.get();
        let scene_defaults = SceneDefaults::default();
        let mut scene = Scene {
            camera: DVec3::ZERO,
            partial: 0.5,
            lid: &cache_lid,
            ..scene_defaults.scene(&world, &base_sprites)
        };
        // Compare the cached world path with the original model renderer,
        // including atlas replacement, current light and animated fallback.
        for nether in [false, true] {
            scene.nether = nether;
            for part in [ChestPart::Single, ChestPart::Left, ChestPart::Right] {
                for y_rot in [0.0, 90.0, 180.0, 270.0] {
                    let kind = Kind::Chest {
                        block: "chest".into(),
                        texture: "entity/chest/normal",
                        part,
                        y_rot,
                        double_with: None,
                    };
                    for (open, packed) in [(0.0, 0xF0), (0.0, 0x7F), (0.5, 0x7F)] {
                        cache_open.set(open);
                        let base = Mat4::from_translation(Vec3::new(3.25, -8.5, 12.75));
                        let mut cached = Vec::new();
                        let mut original = Vec::new();
                        let shapes = renderer.shapes();
                        for (use_cache, out) in [(true, &mut cached), (false, &mut original)] {
                            renderer.render_one(
                                &shapes,
                                &scene,
                                [0; 3],
                                &kind,
                                base,
                                packed,
                                diffuse_lights(nether),
                                false,
                                use_cache,
                                out,
                            );
                        }
                        assert!(!cached.is_empty());
                        assert_eq!(cached.len(), original.len());
                        for (a, b) in cached.iter().zip(&original) {
                            assert!(
                                (Vec3::from_array(a.pos) - Vec3::from_array(b.pos)).length() < 3e-6
                            );
                            assert_eq!(a.uv, b.uv);
                            assert_eq!(a.color, b.color);
                            assert_eq!(a.light, b.light);
                            assert_eq!(a.normal, b.normal);
                            assert_eq!(a.layer, b.layer);
                        }
                    }
                }
            }
        }
        scene.nether = false;
        scene.lid = &|_| 0.0;
        for state in 0..names.len() as u32 {
            let mut base = Vec::new();
            renderer.render_block(&scene, [0; 3], state, Mat4::IDENTITY, 0xff, &mut base);
            let mut cracks = Vec::new();
            renderer.render_breaking(&scene, [0; 3], state, Default::default(), &mut cracks);
            assert!(!cracks.is_empty());
            assert_eq!(
                base.iter().map(|v| v.pos).collect::<Vec<_>>(),
                cracks.iter().map(|v| v.pos).collect::<Vec<_>>()
            );
            assert!(cracks.iter().all(|v| v.layer == 11
                && v.color == u32::MAX
                && v.uv.iter().all(|u| u.is_finite())));
            scene.game_time = 20;
            if state >= 2 {
                scene.lid = &|_| 1.0;
            }
            let mut animated = Vec::new();
            renderer.render_breaking(&scene, [0; 3], state, Default::default(), &mut animated);
            assert!(cracks.iter().zip(&animated).any(|(a, b)| a.pos != b.pos));
            scene.game_time = 0;
            scene.lid = &|_| 0.0;
        }
        Ok(())
    }

    #[test]
    fn classifies_vanilla_block_names() {
        let props = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(a, _)| *a == k)
                    .map(|(_, v)| (*v).to_owned())
            }
        };
        let k = classify(
            "minecraft:light_gray_shulker_box",
            &props(&[("facing", "up")]),
        );
        assert!(
            matches!(k, Kind::Shulker { ref texture, .. } if texture == "entity/shulker/shulker_light_gray")
        );
        let k = classify("minecraft:gray_wall_banner", &props(&[("facing", "west")]));
        assert!(matches!(k, Kind::Banner { color: 0x474F52, wall: true, angle } if angle == 90.0));
        let k = classify(
            "minecraft:wither_skeleton_wall_skull",
            &props(&[("facing", "north")]),
        );
        assert!(matches!(
            k,
            Kind::Skull {
                kind: SkullType::WitherSkeleton,
                wall: Some("north"),
                ..
            }
        ));
        let k = classify("minecraft:piglin_head", &props(&[("rotation", "4")]));
        assert!(matches!(
            k,
            Kind::Skull {
                kind: SkullType::Piglin,
                wall: None,
                segment: 4,
                ..
            }
        ));
        let k = classify(
            "minecraft:chest",
            &props(&[("facing", "north"), ("type", "left")]),
        );
        // A north-facing left half connects to the east (clockwise).
        assert!(matches!(
            k,
            Kind::Chest {
                part: ChestPart::Left,
                double_with: Some([1, 0, 0]),
                texture: "entity/chest/normal_left",
                ..
            }
        ));
        let k = classify(
            "minecraft:waxed_oxidized_copper_chest",
            &props(&[("facing", "south"), ("type", "single")]),
        );
        assert!(matches!(
            k,
            Kind::Chest {
                texture: "entity/chest/copper_oxidized",
                ..
            }
        ));
        assert!(matches!(
            classify("minecraft:lectern", &props(&[("has_book", "false")])),
            Kind::None
        ));
        assert!(matches!(
            classify("minecraft:furnace", &props(&[])),
            Kind::None
        ));
    }
    #[test]
    fn mix_light_matches_shader() {
        let lights = diffuse_lights(false);
        // Straight up: both lights contribute.
        let up = diffuse(Vec3::Y, lights);
        let expected = ((lights.0.y + lights.1.y) * 0.6 + 0.4).min(1.0);
        assert!((up - expected).abs() < 1e-6);
        // Straight down: ambient only.
        assert!((diffuse(-Vec3::Y, lights) - 0.4).abs() < 1e-6);
    }
    /// A face's colour carries its tint alone and its normal carries the
    /// shading: the entity shader applies `minecraft_mix_light` from it, as a
    /// shader pack's lighting does, so a baked shade would be applied twice.
    #[test]
    fn a_face_keeps_its_tint_and_normal_for_the_shader_to_shade() {
        let quad = |y: f32, z0: f32, z1: f32| {
            [
                [0.0, y, z0, 0.0, 0.0],
                [0.0, y, z1, 0.0, 1.0],
                [16.0, y, z1, 1.0, 1.0],
                [16.0, y, z0, 1.0, 0.0],
            ]
        };
        // Opposite windings: the first faces up, the second down.
        let part = ModelPart {
            pose: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            polygons: vec![quad(0.0, 0.0, 16.0), quad(16.0, 16.0, 0.0)],
            children: vec![],
        };
        let mut out = Vec::new();
        draw_part(
            &part,
            "root",
            Mat4::IDENTITY,
            &|_, _| {},
            Paint {
                sprite: Rect {
                    u0: 0.0,
                    v0: 0.0,
                    u1: 1.0,
                    v1: 1.0,
                    w: 16,
                    h: 16,
                },
                tint: 0x123456,
                light: 0,
                lights: diffuse_lights(false),
                glow: None,
            },
            &mut out,
        );
        assert_eq!(out.len(), 8);
        // The same tint on both faces: no directional shade baked in (`pack_color`
        // stores the tint in the vertex colour's BGR byte order).
        let tint = pack_color(0x12_3456, 255, 1.0);
        assert!(out.iter().all(|v| v.color == tint));
        let (up, down) = (&out[0], &out[4]);
        assert_eq!(up.normal, [0, 127, 0, 127]);
        assert_eq!(down.normal, [0, -127, 0, 127]);
        // The shader still gets the difference the old baked colours held.
        let lights = diffuse_lights(false);
        let up_normal = Vec3::new(0.0, f32::from(up.normal[1]) / 127.0, 0.0);
        let down_normal = Vec3::new(0.0, f32::from(down.normal[1]) / 127.0, 0.0);
        assert!(diffuse(up_normal, lights) > diffuse(down_normal, lights));
    }
    /// Lights the entity shader does not know (an item preview's
    /// `Lighting.Entry`) stay baked into the colour, and `normal.w` 0 tells
    /// the shader to keep it: `game/item_draw` passes those for block-entity
    /// items in inventories and hands.
    #[test]
    fn lights_other_than_the_levels_stay_baked() {
        let part = ModelPart {
            pose: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            polygons: vec![[
                [0.0, 0.0, 0.0, 0.0, 0.0],
                [0.0, 0.0, 16.0, 0.0, 1.0],
                [16.0, 0.0, 16.0, 1.0, 1.0],
                [16.0, 0.0, 0.0, 1.0, 0.0],
            ]],
            children: vec![],
        };
        let lights = (Vec3::X, Vec3::Z);
        let mut out = Vec::new();
        draw_part(
            &part,
            "root",
            Mat4::IDENTITY,
            &|_, _| {},
            Paint {
                sprite: Rect {
                    u0: 0.0,
                    v0: 0.0,
                    u1: 1.0,
                    v1: 1.0,
                    w: 16,
                    h: 16,
                },
                tint: 0x12_3456,
                light: 0,
                lights,
                glow: None,
            },
            &mut out,
        );
        let baked = pack_color(0x12_3456, 255, diffuse(Vec3::Y, lights));
        assert!(out.iter().all(|v| v.color == baked));
        assert!(out.iter().all(|v| v.normal == [0; 4]));
        assert_ne!(baked, pack_color(0x12_3456, 255, 1.0));
    }
    #[test]
    fn part_poses_compose_like_model_part() {
        let part = ModelPart {
            pose: [16.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            polygons: vec![[
                [0.0, 0.0, 0.0, 0.0, 0.0],
                [16.0, 0.0, 0.0, 1.0, 0.0],
                [16.0, 0.0, 16.0, 1.0, 1.0],
                [0.0, 0.0, 16.0, 0.0, 1.0],
            ]],
            children: vec![],
        };
        let mut out = Vec::new();
        let rect = Rect {
            u0: 0.0,
            v0: 0.0,
            u1: 0.5,
            v1: 0.5,
            w: 1,
            h: 1,
        };
        draw_part(
            &part,
            "root",
            Mat4::IDENTITY,
            &|_, _| {},
            Paint {
                sprite: rect,
                tint: 0xFFFFFF,
                light: 0,
                lights: diffuse_lights(false),
                glow: None,
            },
            &mut out,
        );
        assert_eq!(out.len(), 4);
        assert_eq!(out[1].pos, [2.0, 0.0, 0.0]);
        assert_eq!(out[2].uv, [0.5, 0.5]);
    }

    /// An OptiFine emissive overlay draws each polygon again with its own sprite at full
    /// brightness, shaded alike.
    #[test]
    fn a_glow_draws_the_part_again_at_full_brightness() {
        let part = ModelPart {
            pose: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            polygons: vec![[
                [0.0, 0.0, 0.0, 0.0, 0.0],
                [16.0, 0.0, 0.0, 1.0, 0.0],
                [16.0, 0.0, 16.0, 1.0, 1.0],
                [0.0, 0.0, 16.0, 0.0, 1.0],
            ]],
            children: vec![],
        };
        let rect = |u0, v0| Rect {
            u0,
            v0,
            u1: u0 + 0.5,
            v1: v0 + 0.5,
            w: 1,
            h: 1,
        };
        let mut out = Vec::new();
        let light = vertex_light(0x52);
        draw_part(
            &part,
            "root",
            Mat4::IDENTITY,
            &|_, _| {},
            Paint {
                sprite: rect(0.0, 0.0),
                tint: 0xFFFFFF,
                light,
                lights: diffuse_lights(false),
                glow: Some(rect(0.5, 0.5)),
            },
            &mut out,
        );
        assert_eq!(out.len(), 8);
        let (base, glow) = out.split_at(4);
        assert!(base.iter().all(|v| v.light == light));
        assert!(glow.iter().all(|v| v.light == 240 | (240 << 8)));
        assert_eq!(glow[2].uv, [1.0, 1.0]);
        assert_eq!(base[2].uv, [0.5, 0.5]);
        for (b, g) in base.iter().zip(glow) {
            assert_eq!((b.pos, b.color), (g.pos, g.color));
        }
    }

    #[test]
    fn sign_text_uses_world_glyph_metrics_for_clipping_layout_and_quads() {
        use std::fs;
        // The native atlas crops the 8x8 animation frame. A font page reads
        // the entire 8x16 sheet scaled to height 8, making A half as wide.
        let dir = tempfile::tempdir().unwrap();
        let assets = dir.path().join("assets/minecraft");
        fs::create_dir_all(assets.join("textures/font")).unwrap();
        fs::create_dir_all(assets.join("font")).unwrap();
        fs::write(
            assets.join("font/default.json"),
            r#"{"providers":[{"type":"bitmap","file":"minecraft:font/a.png","height":8,"ascent":7,"chars":["A"]}]}"#,
        )
        .unwrap();
        let sheet = assets.join("textures/font/a.png");
        fs::write(sheet.with_extension("png.mcmeta"), r#"{"animation":{}}"#).unwrap();
        let mut encoder = png::Encoder::new(fs::File::create(sheet).unwrap(), 8, 16);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&[255; 8 * 16 * 4])
            .unwrap();
        let source = crate::resource_source::ResourceSource::directory(dir.path().to_owned());
        let atlas = crate::hud::HudAtlas::build(&source).unwrap();
        let world = World::new(BlockStateId(0), 1);
        let sprites = HashMap::new();
        let scene_defaults = SceneDefaults::default();
        let glyph = |c| atlas.font.glyph(c);
        let mut scene = scene_defaults.sign_scene(&world, &sprites, &glyph);
        scene.font = Some(&atlas.font);
        let mut data = SignData {
            hanging: true,
            ..Default::default()
        };
        data.front.lines[0] = "A".repeat(13);
        data.front.lines[1] = "§l§nAA§rA".into();
        let layout = || sign_text_calls(&scene, &data, &data.front, Mat4::IDENTITY, 0, false);

        atlas.font.enable_pages(true, false);
        let native = layout();
        assert_eq!(native[0].text, "AAAAAA");
        assert_eq!(native[0].x, -27.0);
        let mut vertices = Vec::new();
        draw_text(&scene, &native[0], &mut vertices);
        let stock_uv = vertices[0].uv;
        assert_eq!(vertices[1].pos[0], -19.0);
        assert_eq!(vertices[4].pos[0], -18.0);

        atlas.font.enable_pages(false, true);
        let paged = layout();
        assert_eq!(paged[0].text, "AAAAAAAAAAAA");
        assert_eq!(paged[0].x, -30.0);
        vertices.clear();
        draw_text(&scene, &paged[0], &mut vertices);
        assert_eq!(vertices[0].uv, stock_uv);
        assert_eq!(vertices[1].pos[0], -26.0);
        assert_eq!(vertices[4].pos[0], -25.0);
        // Two bold advances of 6, then a plain 5, centred as one line.
        assert_eq!((paged[1].x, paged[2].x), (-8.0, 4.0));
        vertices.clear();
        draw_text(&scene, &paged[1], &mut vertices);
        assert_eq!(vertices[9].pos[0], -2.0); // first underline ends at the next pen
        assert_eq!(vertices[21].pos[0], paged[2].x);
    }

    #[test]
    fn sign_text_carries_font_pages_in_both_depth_modes() {
        let (_dir, atlas) = crate::font::marker_font_atlas(true);
        let world = World::new(BlockStateId(0), 1);
        let sprites = HashMap::new();
        let scene_defaults = SceneDefaults::default();
        let glyph = |c| atlas.font.glyph(c);
        let mut scene = scene_defaults.sign_scene(&world, &sprites, &glyph);
        scene.font = Some(&atlas.font);
        let call = TextCall {
            matrix: Mat4::IDENTITY,
            x: 0.,
            y: 0.,
            text: "A".into(),
            style: Style {
                font: Some("fixture:one".into()),
                ..Default::default()
            },
            color: u32::MAX,
            outline: 0xff00_0000,
            light: 0xf0f0,
            tier: crate::mesher::LOW,
        };
        let mut vertices = Vec::new();
        draw_text(&scene, &call, &mut vertices);
        let (outline, fill) = vertices.split_at(8 * 4);
        assert!(
            outline
                .iter()
                .all(|v| v.layer & 0xffff == crate::gfx::WORLD_TEXT_OVERLAY)
        );
        assert_eq!(fill.len(), 4);
        assert!(
            fill.iter()
                .all(|v| v.layer & 0xffff == crate::gfx::WORLD_TEXT_POLYGON_OFFSET_OVERLAY)
        );
        assert!(
            vertices
                .iter()
                .all(|v| v.layer >> 16 == 1 && v.light & 0xffff == 0xf0f0 && v.light >> 16 != 0)
        );
        let texel = |v: &Vertex| v.glint_uv.map(|x| (x * 256.).floor() as u32);
        assert_eq!(texel(&fill[0]), [0, 19]);
        assert_eq!(texel(&fill[2]), [1, 18]);
    }

    /// TextFeatureRenderer.renderText: an outlined call's text is drawn over
    /// its outline (Font.DisplayMode.POLYGON_OFFSET), never level with it,
    /// and plain text stays on the sign's plane.
    #[test]
    fn outlined_sign_text_sits_in_front_of_its_outline() {
        let world = World::new(BlockStateId(0), 1);
        let sprites = HashMap::new();
        let glyph = |_: char| {
            let rect = Rect {
                u0: 0.0,
                v0: 0.0,
                u1: 0.0625,
                v1: 0.0625,
                w: 8,
                h: 8,
            };
            Glyph {
                rect: Some(rect),
                right: 8.0,
                bottom: 8.0,
                advance: 6.0,
                ..Glyph::default()
            }
        };
        let scene_defaults = SceneDefaults::default();
        let scene = scene_defaults.sign_scene(&world, &sprites, &glyph);
        let mut call = TextCall {
            matrix: Mat4::IDENTITY,
            x: 0.0,
            y: 0.0,
            text: "Hi".into(),
            style: Style::default(),
            color: 0xFFFF_FF00,
            outline: 0xFF33_3300,
            light: 240 | 240 << 8,
            tier: 0,
        };
        let mut out = Vec::new();
        draw_text(&scene, &call, &mut out);
        // Eight outline copies, then the text, four corners a glyph.
        assert_eq!(out.len(), 9 * 2 * 4);
        let (outline, text) = out.split_at(8 * 2 * 4);
        let front = outline.iter().map(|v| v.pos[2]).fold(f32::MIN, f32::max);
        assert!(
            text.iter().all(|v| v.pos[2] > front),
            "text z {:?} not in front of the outline at {front}",
            text.iter().map(|v| v.pos[2]).collect::<Vec<_>>()
        );
        call.outline = 0;
        out.clear();
        draw_text(&scene, &call, &mut out);
        assert_eq!(out.len(), 2 * 4);
        assert!(out.iter().all(|v| v.pos[2] == 0.0));
    }

    /// BakedSheetGlyph draws a glyph over its own box from the pen
    /// (x + left .. x + right, y + up .. y + down), not a fixed 8x8 cell. With
    /// Force Unicode Font a Latin letter is an 8x16 Unifont glyph at half
    /// scale: 4 units wide and 8 tall, advancing 5 (#8699).
    #[test]
    fn sign_text_draws_each_glyph_over_its_own_box() {
        let world = World::new(BlockStateId(0), 1);
        let sprites = HashMap::new();
        let glyph = |_: char| Glyph {
            rect: Some(Rect {
                u0: 0.0,
                v0: 0.0,
                u1: 0.0625,
                v1: 0.125,
                w: 8,
                h: 16,
            }),
            left: 0.0,
            top: 0.0,
            right: 4.0,
            bottom: 8.0,
            advance: 5.0,
            offset: 0.5,
        };
        let scene_defaults = SceneDefaults::default();
        let scene = scene_defaults.sign_scene(&world, &sprites, &glyph);
        let call = TextCall {
            matrix: Mat4::IDENTITY,
            x: 10.0,
            y: 2.0,
            text: "ab".into(),
            style: Style::default(),
            color: 0xFF00_0000,
            outline: 0,
            light: 240 | 240 << 8,
            tier: 0,
        };
        let mut out = Vec::new();
        draw_text(&scene, &call, &mut out);
        let boxes: Vec<_> = out
            .chunks(4)
            .map(|q| {
                let xs = q.iter().map(|v| v.pos[0]);
                let ys = q.iter().map(|v| v.pos[1]);
                [
                    xs.clone().fold(f32::MAX, f32::min),
                    xs.fold(f32::MIN, f32::max),
                    ys.clone().fold(f32::MAX, f32::min),
                    ys.fold(f32::MIN, f32::max),
                ]
            })
            .collect();
        assert_eq!(boxes, [[10.0, 14.0, 2.0, 10.0], [15.0, 19.0, 2.0, 10.0]]);
    }

    #[test]
    fn styled_sign_quads_follow_vanilla_glyph_and_effect_bounds() {
        let white = Rect {
            u0: 0.0,
            v0: 0.0,
            u1: 0.1,
            v1: 0.1,
            w: 1,
            h: 1,
        };
        let glyph = |c| Glyph {
            rect: (c != ' ').then_some(white),
            left: 0.0,
            right: 4.0,
            top: 0.0,
            bottom: 8.0,
            advance: 5.0,
            offset: 0.5,
        };
        let mut call = TextCall {
            matrix: Mat4::IDENTITY,
            x: 0.0,
            y: 0.0,
            text: "A ".into(),
            color: 0xff123456,
            outline: 0,
            light: 240,
            tier: crate::mesher::LOW,
            style: Style {
                bold: Some(true),
                italic: Some(true),
                underlined: Some(true),
                strikethrough: Some(true),
                ..Default::default()
            },
        };
        let mut out = Vec::new();
        push_text(&glyph, Some(white), &call.run(), &mut out);
        // BakedSheetGlyph: bold expands by 0.1, italic shears by 1 - y/4,
        // the second bold glyph is 0.5 along and 0.001 in front (Unihex).
        assert_eq!(out.len(), 24);
        for (got, expected) in out[0].pos.iter().zip([-1.1, 8.1, 0.0]) {
            assert!((got - expected).abs() < 1e-6);
        }
        assert!((out[4].pos[0] - out[0].pos[0] - 0.5).abs() < 1e-6);
        assert_eq!(out[4].pos[2], 0.001);
        assert_eq!(out[8].pos, [-1.0, 4.5, 0.01]);
        assert_eq!(out[12].pos, [-1.0, 9.0, 0.01]);
        assert_eq!(out[21].pos, [11.0, 9.0, 0.01]); // underline crosses the space
        assert!(out.iter().all(|v| v.color == 0xff563412 && v.light == 240));
        call.outline = 0xff010203;
        out.clear();
        push_text(&glyph, Some(white), &call.run(), &mut out);
        // Eight outlines contain glyphs only; effects appear once, in front.
        assert_eq!(out.len(), 8 * 8 + 24);
        assert!((out[0].pos[0] - -1.6).abs() < 1e-6);
        assert!(out[64..].iter().all(|v| v.pos[2] >= TEXT_OVER_OUTLINE));
        // The glow tier reaches bold copies, outlines and decoration quads.
        assert!(out.iter().all(|v| v.layer >> 16 == 1));
        call.tier = 0;
        out.clear();
        push_text(&glyph, Some(white), &call.run(), &mut out);
        assert!(out.iter().all(|v| v.layer >> 16 == 0));
    }

    #[test]
    fn styled_sign_clipping_counts_bold_width_and_preserves_resets() {
        let line = Text::legacy("§lAB§r東Z");
        let advance = |_: char, s: &Style| 5.0 + if s.is_bold() { 0.5 } else { 0.0 };
        let shown = first_line(line, 16.0, advance);
        assert_eq!(shown.plain(), "AB東");
        assert_eq!(
            shown.chars().map(|(_, s)| s.is_bold()).collect::<Vec<_>>(),
            [true, true, false]
        );
    }

    /// The front text calls of a sign whose every glyph advances 6.
    fn front_calls(data: &SignData, near: bool) -> Vec<(String, f32, f32, u32, u32)> {
        let world = World::new(BlockStateId(0), 1);
        let sprites = HashMap::new();
        let glyph = |_: char| Glyph {
            advance: 6.0,
            ..Glyph::default()
        };
        let scene_defaults = SceneDefaults::default();
        let scene = scene_defaults.sign_scene(&world, &sprites, &glyph);
        sign_text_calls(&scene, data, &data.front, Mat4::IDENTITY, 0, near)
            .into_iter()
            .map(|c| (c.text, c.x, c.y, c.color, c.outline))
            .collect()
    }
    fn sign_with(lines: [Tag; 4]) -> SignData {
        let mut data = SignData::default();
        data.decode(&Tag::compound([(
            "front_text",
            Tag::compound([("messages", Tag::List(lines.to_vec()))]),
        )]));
        data
    }
    fn colored(text: &str, color: &str) -> Tag {
        Tag::compound([
            ("text", Tag::String(text.into())),
            ("color", Tag::String(color.into())),
        ])
    }

    /// `Font.StringRenderOutput`: a glyph takes its style's colour and the
    /// sign's dark text colour only when the style has none (#9783). A line
    /// of two colours is two calls, the second where the first ends, the
    /// whole line centred.
    #[test]
    fn sign_text_takes_each_lines_own_colors() {
        let mut two = colored("ab", "red");
        let Tag::Compound(parts) = &mut two else {
            unreachable!()
        };
        parts.insert("extra".into(), Tag::List(vec![colored("cd", "blue")]));
        let data = sign_with([
            Tag::String("plain".into()),
            colored("Online", "green"),
            two,
            Tag::String("".into()),
        ]);
        // Black dye: the dark text colour is black. Sign lines are 10 apart
        // from 20 above the middle.
        assert_eq!(
            front_calls(&data, false),
            [
                ("plain".to_owned(), -15.0, -20.0, 0xFF00_0000, 0),
                ("Online".to_owned(), -18.0, -10.0, 0xFF55_FF55, 0),
                ("ab".to_owned(), -12.0, 0.0, 0xFFFF_5555, 0),
                ("cd".to_owned(), 0.0, 0.0, 0xFF55_55FF, 0),
                (String::new(), 0.0, 10.0, 0xFF00_0000, 0),
            ]
        );
    }

    /// A glowing sign's own colour still wins over its dye, and the outline
    /// stays the dye's dark colour. `§` codes in a line colour it too, and
    /// `§r` goes back to the sign's colour.
    #[test]
    fn glowing_sign_text_keeps_its_outline_under_a_lines_own_colors() {
        let mut data = sign_with([
            Tag::String("plain".into()),
            colored("Online", "green"),
            Tag::String("§cRed§rX".into()),
            Tag::String("".into()),
        ]);
        data.front.color = 14;
        data.front.glowing = true;
        let (red, outline) = (0xFFFF_0000, 0xFF66_0000);
        assert_eq!(
            front_calls(&data, true),
            [
                ("plain".to_owned(), -15.0, -20.0, red, outline),
                ("Online".to_owned(), -18.0, -10.0, 0xFF55_FF55, outline),
                ("Red".to_owned(), -12.0, 0.0, 0xFFFF_5555, outline),
                ("X".to_owned(), 6.0, 0.0, red, outline),
                (String::new(), 0.0, 10.0, red, outline),
            ]
        );
    }

    /// The text that fits the sign is drawn, in the colour it had.
    #[test]
    fn a_long_colored_line_is_cut_where_it_stops_fitting() {
        // 90 wide: fifteen glyphs of 6.
        let data = sign_with([
            colored("abcdefghijklmnopqrst", "gold"),
            Tag::String("".into()),
            Tag::String("".into()),
            Tag::String("".into()),
        ]);
        assert_eq!(
            front_calls(&data, false)[0],
            ("abcdefghijklmno".to_owned(), -45.0, -20.0, 0xFFFF_AA00, 0)
        );
    }

    #[test]
    fn cached_sign_text_matches_and_follows_changes() {
        let renderer = BlockEntityRenderer {
            vanilla: Default::default(),
            shapes: Default::default(),
            kinds: vec![
                Kind::Sign {
                    hanging: false,
                    wall: false,
                    angle: 180.0,
                },
                Kind::Sign {
                    hanging: true,
                    wall: true,
                    angle: 90.0,
                },
            ]
            .into(),
            pot_patterns: Default::default(),
            visibility: None,
            sign_texts: Mutex::default(),
            static_geometry: Mutex::default(),
            still: Mutex::default(),
            sign_cache_enabled: AtomicBool::new(false),
            static_cache_has_data: AtomicBool::new(false),
            empty_snapshot_revision: AtomicU64::new(0),
            distant: Mutex::default(),
        };
        let world = World::new(BlockStateId(0), 1);
        let sprites = HashMap::new();
        let text = |line: &str, glowing| SignText {
            lines: [line.into(), "two".into(), String::new(), "four".into()],
            color: 3,
            glowing,
            ..Default::default()
        };
        let first_text = SignData {
            front: text("one", false),
            ..Default::default()
        };
        let changed = SignData {
            front: text("changed", false),
            ..Default::default()
        };
        let glowing = SignData {
            back: text("glow", true),
            ..changed.clone()
        };
        let wide = std::cell::Cell::new(6.0);
        let glyph_reads = std::cell::Cell::new(0);
        let glyph = |c: char| {
            glyph_reads.set(glyph_reads.get() + 1);
            let u = f32::from(c as u8 % 16) / 16.0;
            let rect = Rect {
                u0: u,
                v0: 0.0,
                u1: u + 0.0625,
                v1: 0.0625,
                w: 8,
                h: 8,
            };
            Glyph {
                rect: (c != ' ').then_some(rect),
                right: 8.0,
                bottom: 8.0,
                advance: wide.get(),
                ..Glyph::default()
            }
        };
        let (first_sign, changed_sign, glowing_sign) = (
            |_| Some(&first_text),
            |_| Some(&changed),
            |_| Some(&glowing),
        );
        let scene_defaults = SceneDefaults::default();
        let mut scene = Scene {
            camera: DVec3::new(3.25, 70.5, -4.75),
            partial: 0.0,
            sign: &first_sign,
            glyph: &glyph,
            ..scene_defaults.scene(&world, &sprites)
        };
        let check = |scene: &Scene, pos: [i32; 3], state: u32| {
            let mut cached = Vec::new();
            renderer.render(scene, [(pos, state)].iter(), &mut cached);
            let corner = DVec3::new(f64::from(pos[0]), f64::from(pos[1]), f64::from(pos[2]));
            let mut original = Vec::new();
            let shapes = renderer.shapes();
            renderer.render_one(
                &shapes,
                scene,
                pos,
                renderer.kind(state),
                Mat4::from_translation((corner - scene.camera).as_vec3()),
                world.light(pos[0], pos[1], pos[2]),
                diffuse_lights(false),
                false,
                true,
                &mut original,
            );
            assert!(!cached.is_empty());
            assert_eq!(cached.len(), original.len());
            for (a, b) in cached.iter().zip(&original) {
                assert!((Vec3::from_array(a.pos) - Vec3::from_array(b.pos)).length() < 1e-5);
                assert_eq!((a.uv, a.color, a.light), (b.uv, b.color, b.light));
            }
            cached.len()
        };
        let (pos, other) = ([1, 70, 2], [-3, 64, 9]);
        let first = check(&scene, pos, 0);
        // The camera moves: the same text, moved.
        scene.camera.x += 0.5;
        check(&scene, pos, 0);
        // New text, glowing text near and far, another state, other glyphs.
        scene.sign = &changed_sign;
        assert_ne!(check(&scene, pos, 0), first);
        scene.sign = &glowing_sign;
        check(&scene, pos, 0);
        scene.camera.z -= 20.0;
        check(&scene, pos, 0);
        check(&scene, pos, 1);
        check(&scene, other, 1);
        wide.set(5.0);
        scene.glyphs = (1, 0);
        check(&scene, pos, 1);
        // With the same game time and data, plain text reuses its vertices,
        // but obfuscated text must ask the font for fresh glyphs each frame.
        let mut vertices = Vec::new();
        let reads = glyph_reads.get();
        renderer.render(&scene, [(pos, 1)].iter(), &mut vertices);
        assert_eq!(glyph_reads.get(), reads);
        let animated = SignData {
            front: text("§kSecret", false),
            ..Default::default()
        };
        let animated_sign = |_| Some(&animated);
        scene.sign = &animated_sign;
        renderer.render(&scene, [(pos, 0)].iter(), &mut vertices);
        let reads = glyph_reads.get();
        renderer.render(&scene, [(pos, 0)].iter(), &mut vertices);
        assert!(glyph_reads.get() > reads);
        // A saved style can animate a later line without any legacy codes.
        let styled = sign_with([
            Tag::String("plain".into()),
            Tag::compound([
                ("text", Tag::String("hidden".into())),
                ("obfuscated", Tag::Byte(1)),
            ]),
            Tag::String("".into()),
            Tag::String("".into()),
        ]);
        let styled_sign = |_| Some(&styled);
        scene.sign = &styled_sign;
        check(&scene, pos, 0);
        let reads = glyph_reads.get();
        renderer.render(&scene, [(pos, 0)].iter(), &mut vertices);
        assert!(glyph_reads.get() > reads);
        scene.sign = &first_sign;
        // Signs out of view for a while are dropped.
        scene.game_time = 2 * SIGN_TEXT_KEEP;
        check(&scene, pos, 0);
        assert_eq!(renderer.sign_texts.lock().unwrap().signs.len(), 1);
    }
    #[test]
    fn first_line_wraps_on_bytes_without_splitting_a_char() {
        let advance = |c: char, _: &Style| if c == ' ' { 4.0 } else { 6.0 };
        assert_eq!(
            first_line(Text::literal("ab cd ef"), 13.0, advance).plain(),
            "ab"
        );
        assert_eq!(
            first_line(Text::literal("abcdef"), 13.0, advance).plain(),
            "ab"
        );
        assert_eq!(
            first_line(Text::literal("\u{6771}"), 3.0, advance).plain(),
            "\u{6771}"
        );
        assert_eq!(
            first_line(Text::literal("ab\ncd"), 100.0, advance).plain(),
            "ab"
        );
    }
    /// `rendertype_end_portal` culls back faces, and `AbstractEndPortalRenderer`
    /// submits the unit cube's two Y faces. Both are wound outward, so of each
    /// face only the side looking at the camera draws: the portal shows one
    /// surface from above and one from below, never both at once.
    /// `RenderPipelines.BEACON_BEAM_OPAQUE` / `_TRANSLUCENT` keep the default
    /// back-face culling, so a camera inside a beam sees no wall of it.
    #[test]
    fn beacon_beam_faces_cull_their_backs() {
        let rect = Rect {
            u0: 0.0,
            v0: 0.0,
            u1: 1.0,
            v1: 1.0,
            w: 16,
            h: 16,
        };
        let mut out = Vec::new();
        beacon_beam(Vec3::ZERO, &[(0xFFFFFF, 4)], 0.0, 1.0, rect, &mut out);
        assert_eq!(out.len(), 32, "solid and glow, four quads each");
        assert!(out.iter().all(|v| v.normal == CULL_BACK));
    }
    #[test]
    fn the_end_portal_cube_is_one_sided() {
        let mut out = Vec::new();
        portal_cube(
            Mat4::IDENTITY,
            &[Direction::Down, Direction::Up],
            END_PORTAL_LAYER,
            &mut out,
        );
        // `TheEndPortalBlockEntity.shouldRenderFace` keeps the Y faces only.
        assert_eq!(out.len(), 8, "the cube submits both Y faces");
        assert!(
            out.iter().all(|v| v.normal == CULL_BACK),
            "rendertype_end_portal culls back faces"
        );
        // Each face is wound outward, so the shader's `!front` discard keeps the
        // camera-facing side of it and drops the other.
        let facing = |quad: &[Vertex]| {
            let p = |i: usize| Vec3::from(quad[i].pos);
            (p(1) - p(0)).cross(p(2) - p(0))
        };
        assert!(facing(&out[..4]).y < 0.0, "the Down face looks down");
        assert!(facing(&out[4..]).y > 0.0, "the Up face looks up");
    }

    /// `DecoratedPotRenderer` submits every part with `RenderTypes.entitySolid`,
    /// whose pipeline culls back faces. The pot's `top` and `bottom` are flat
    /// boxes, so without that cull both sides of each plane are drawn and they
    /// z-fight: the pot renders wrong.
    #[test]
    fn the_decorated_pot_culls_its_back_faces() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/horizon-client")
            .join(horizon_core::VANILLA_VERSION);
        if !root.join("entity-models.json").exists() {
            return;
        }
        let assets = Assets::load(&root).unwrap();
        let registry = assets.registry;
        let defaults = horizon_world::item_defaults::read(&root).unwrap();
        let renderer = BlockEntityRenderer::load(
            &horizon_assets::resource_source::ResourceRoot::directory(root.to_path_buf()),
            registry,
            &defaults,
        )
        .unwrap();
        let state = registry.default_state("minecraft:decorated_pot").unwrap();
        let sprites: HashMap<String, Rect> = [
            "entity/decorated_pot/decorated_pot_base",
            "entity/decorated_pot/decorated_pot_side",
        ]
        .into_iter()
        .map(|name| {
            (
                name.to_owned(),
                Rect {
                    u0: 0.25,
                    v0: 0.125,
                    u1: 0.375,
                    v1: 0.25,
                    w: 16,
                    h: 16,
                },
            )
        })
        .collect();
        let world = World::new(BlockStateId(0), 1);
        let scene_defaults = SceneDefaults::default();
        let scene = Scene {
            camera: DVec3::ZERO,
            partial: 0.5,
            ..scene_defaults.scene(&world, &sprites)
        };
        let mut verts = Vec::new();
        renderer.render_block(&scene, [0; 3], state.0, Mat4::IDENTITY, 0xff, &mut verts);
        // Vanilla submits 28 quads for a plain pot, and the cull keeps them all.
        assert_eq!(
            verts.len() / 4,
            28,
            "the pot submits all of vanilla's quads"
        );
        // A part the shader shades keeps its normal (#15322): `w` alone says cull.
        assert!(
            verts
                .iter()
                .all(|v| v.normal[3] == crate::mesher::SHADED_CULL_W && v.normal[..3] != [0; 3]),
            "entitySolid culls the pot's back faces and shades it by its normals"
        );
    }

    #[test]
    fn a_chest_jem_reshapes_the_closed_chest_and_paints_its_texture() {
        use crate::block_entity_cem::tests::{BOX, pack};
        let vanilla = Arc::new(BlockEntityShapes::new(
            HashMap::from([("chest", chest())]),
            HashMap::new(),
        ));
        let renderer = BlockEntityRenderer {
            shapes: RwLock::new(vanilla.clone()),
            vanilla,
            kinds: Default::default(),
            pot_patterns: Default::default(),
            visibility: None,
            sign_texts: Mutex::default(),
            static_geometry: Mutex::default(),
            still: Mutex::default(),
            sign_cache_enabled: AtomicBool::new(false),
            static_cache_has_data: AtomicBool::new(false),
            empty_snapshot_revision: AtomicU64::new(0),
            distant: Mutex::default(),
        };
        // No block entity's `.jem` (a mob's only): vanilla's shapes, not a copy.
        let empty = pack("render-none", &[("optifine/cem/zombie.jem", "{}".into())]);
        assert!(Arc::ptr_eq(
            &renderer.shapes_for(&horizon_assets::resource_source::ResourceSource::directory(
                empty.to_path_buf()
            )),
            &renderer.vanilla
        ));
        let root = pack(
            "render-chest",
            &[(
                "optifine/cem/chest.jem",
                format!(
                    r#"{{"texture": "textures/entity/chest/fancy.png",
                        "models": [{{"part": "lid", {BOX}}}]}}"#
                ),
            )],
        );
        renderer.set_shapes(renderer.shapes_for(
            &horizon_assets::resource_source::ResourceSource::directory(root.to_path_buf()),
        ));
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&empty);
        let rect = |u0: f32| Rect {
            u0,
            v0: 0.0,
            u1: u0 + 0.2,
            v1: 0.2,
            w: 16,
            h: 16,
        };
        let sprites: HashMap<String, Rect> = [
            ("entity/chest/normal", rect(0.0)),
            ("entity/chest/ender", rect(0.2)),
            ("entity/chest/fancy", rect(0.4)),
            ("entity/chest/copper", rect(0.6)),
        ]
        .map(|(name, r)| (name.to_owned(), r))
        .into();
        let world = World::new(BlockStateId(0), 1);
        let scene_defaults = SceneDefaults::default();
        let scene = Scene {
            camera: DVec3::ZERO,
            partial: 0.0,
            ..scene_defaults.scene(&world, &sprites)
        };
        // A closed single chest of `block` drawn by `renderer`: positions and UVs.
        let draw = |renderer: &BlockEntityRenderer, block: &str, texture: &'static str| {
            let kind = Kind::Chest {
                block: block.into(),
                texture,
                part: ChestPart::Single,
                y_rot: 0.0,
                double_with: None,
            };
            let mut out = Vec::new();
            let shapes = renderer.shapes();
            renderer.render_one(
                &shapes,
                &scene,
                [0; 3],
                &kind,
                Mat4::IDENTITY,
                0xF0,
                diffuse_lights(false),
                false,
                true,
                &mut out,
            );
            out.iter().map(|v| (v.pos, v.uv)).collect::<Vec<_>>()
        };
        // The chest's three faces become the bottom's, the lock's and the custom lid's six, in
        // the `.jem`'s texture. Ender and copper chests have no file of their own: vanilla's
        // three faces in their own textures. (Trapped chests: `block_entity_cem`'s tests; their
        // texture turns festive in late December.)
        for (block, texture, u0, faces) in [
            ("chest", "entity/chest/normal", 0.4, 8),
            ("ender_chest", "entity/chest/ender", 0.2, 3),
            ("copper_chest", "entity/chest/copper", 0.6, 3),
        ] {
            let out = draw(&renderer, block, texture);
            assert_eq!(out.len(), faces * 4, "{block}");
            assert!(
                out.iter().all(|(_, uv)| (u0..=u0 + 0.2).contains(&uv[0])),
                "{block}"
            );
        }
        // A copper chest draws exactly what it draws without any pack.
        let plain = BlockEntityRenderer {
            shapes: RwLock::new(renderer.vanilla.clone()),
            vanilla: renderer.vanilla.clone(),
            kinds: Default::default(),
            pot_patterns: Default::default(),
            visibility: None,
            sign_texts: Mutex::default(),
            static_geometry: Mutex::default(),
            still: Mutex::default(),
            sign_cache_enabled: AtomicBool::new(false),
            static_cache_has_data: AtomicBool::new(false),
            empty_snapshot_revision: AtomicU64::new(0),
            distant: Mutex::default(),
        };
        assert_eq!(
            draw(&renderer, "copper_chest", "entity/chest/copper"),
            draw(&plain, "copper_chest", "entity/chest/copper")
        );
        // The atlas has no such texture: vanilla's.
        let shapes = renderer.shapes();
        assert_eq!(
            shapes.texture("chest", "entity/chest/normal", &HashMap::new()),
            "entity/chest/normal"
        );
    }

    /// A chest drawn with its CEM texture draws that texture's emissive overlay over it at
    /// full brightness, as the atlas pairs the overlay beside the CEM texture.
    #[test]
    fn a_chest_cem_texture_glows_with_its_overlay() {
        use crate::block_entity_cem::tests::{BOX, pack};
        let root = pack(
            "render-chest-glow",
            &[
                (
                    "optifine/cem/chest.jem",
                    format!(
                        r#"{{"texture": "optifine/cem/chest.png",
                            "models": [{{"part": "lid", {BOX}}}]}}"#
                    ),
                ),
                ("optifine/cem/chest.png", "png".into()),
                ("optifine/cem/chest_e.png", "png".into()),
            ],
        );
        let source = ResourceSource::directory(root.to_path_buf());
        // Pair the CEM folder's textures as the entity atlas does.
        let mut emissive = horizon_optifine::emissive::Emissive::scan(
            &source,
            &horizon_optifine::random_textures::RandomTextures::scan(&source),
        );
        let cem = horizon_optifine::cem::files::texture_files(&source);
        emissive.pair_beside(
            &source,
            cem.iter()
                .map(|(file, name)| (file.as_str(), name.as_str())),
        );
        assert_eq!(
            emissive.overlay("minecraft:optifine/cem/chest"),
            Some("minecraft:optifine/cem/chest_e")
        );
        let vanilla = Arc::new(BlockEntityShapes::new(
            HashMap::from([("chest", chest())]),
            HashMap::new(),
        ));
        let renderer = BlockEntityRenderer {
            shapes: RwLock::new(vanilla.clone()),
            vanilla,
            kinds: Default::default(),
            pot_patterns: RwLock::new(HashMap::new()),
            visibility: None,
            sign_texts: Mutex::default(),
            static_geometry: Mutex::default(),
            still: Mutex::default(),
            sign_cache_enabled: AtomicBool::new(false),
            static_cache_has_data: AtomicBool::new(false),
            empty_snapshot_revision: AtomicU64::new(0),
            distant: Mutex::default(),
        };
        renderer.set_shapes(renderer.shapes_for(&source));
        let _ = std::fs::remove_dir_all(&root);
        let rect = |u0: f32| Rect {
            u0,
            v0: 0.0,
            u1: u0 + 0.2,
            v1: 0.2,
            w: 16,
            h: 16,
        };
        let sprites: HashMap<String, Rect> = [
            ("minecraft:optifine/cem/chest", rect(0.0)),
            ("minecraft:optifine/cem/chest_e", rect(0.4)),
        ]
        .map(|(name, r)| (name.to_owned(), r))
        .into();
        let world = World::new(BlockStateId(0), 1);
        let scene_defaults = SceneDefaults::default();
        let scene = Scene {
            camera: DVec3::ZERO,
            partial: 0.0,
            emissive: &emissive,
            ..scene_defaults.scene(&world, &sprites)
        };
        let kind = Kind::Chest {
            block: "chest".into(),
            texture: "entity/chest/normal",
            part: ChestPart::Single,
            y_rot: 0.0,
            double_with: None,
        };
        let mut out = Vec::new();
        let shapes = renderer.shapes();
        renderer.render_one(
            &shapes,
            &scene,
            [0; 3],
            &kind,
            Mat4::IDENTITY,
            0xF0,
            diffuse_lights(false),
            false,
            false,
            &mut out,
        );
        assert!(!out.is_empty());
        // Every polygon draws again in its overlay, at full brightness and in the overlay's
        // corner of the atlas, beside its own drawing in the CEM texture's corner.
        let glow: Vec<_> = out.iter().filter(|v| v.light == FULL_BRIGHT).collect();
        assert_eq!(glow.len() * 2, out.len());
        assert!(glow.iter().all(|v| (0.4..=0.6).contains(&v.uv[0])));
        assert!(
            out.iter()
                .filter(|v| v.light != FULL_BRIGHT)
                .all(|v| v.uv[0] <= 0.2)
        );
    }

    #[test]
    fn render_state_draws_standalone_special_blocks_without_block_entities() {
        let flag_part = ModelPart::parse(&serde_json::json!({
            "texture": [64, 64],
            "root": {
                "origin": [0.0, 0.0, 0.0],
                "rotation": [0.0, 0.0, 0.0],
                "scale": [1.0, 1.0, 1.0],
                "boxes": [],
                "children": {
                    "flag": {
                        "origin": [0.0, 0.0, 0.0],
                        "rotation": [0.0, 0.0, 0.0],
                        "scale": [1.0, 1.0, 1.0],
                        "boxes": [{
                            "origin": [-10.0, 0.0, -2.0],
                            "size": [20.0, 40.0, 1.0],
                            "uv": [0, 0]
                        }],
                        "children": {}
                    }
                }
            }
        }));
        let vanilla = Arc::new(BlockEntityShapes::new(
            HashMap::from([
                ("double_chest_left", chest()),
                ("standing_banner", chest()),
                ("standing_banner_flag", flag_part),
            ]),
            HashMap::new(),
        ));
        let renderer = BlockEntityRenderer {
            shapes: RwLock::new(vanilla.clone()),
            vanilla,
            kinds: vec![
                Kind::None,
                Kind::Chest {
                    block: "chest".into(),
                    texture: "entity/chest/normal_left",
                    part: ChestPart::Left,
                    y_rot: 0.0,
                    double_with: Some([1, 0, 0]),
                },
                Kind::Banner {
                    color: 0xFFFF_FFFF,
                    wall: false,
                    angle: 0.0,
                },
                Kind::EndGateway { state: 3 },
            ]
            .into(),
            pot_patterns: Default::default(),
            visibility: None,
            sign_texts: Mutex::default(),
            static_geometry: Mutex::default(),
            still: Mutex::default(),
            sign_cache_enabled: AtomicBool::new(false),
            static_cache_has_data: AtomicBool::new(false),
            empty_snapshot_revision: AtomicU64::new(0),
            distant: Mutex::default(),
        };
        let rect = Rect {
            u0: 0.0,
            v0: 0.0,
            u1: 0.5,
            v1: 0.5,
            w: 16,
            h: 16,
        };
        let sprites: HashMap<String, Rect> = [
            ("entity/chest/normal_left", rect),
            ("entity/chest/christmas_left", rect),
            ("entity/banner/banner_base", rect),
        ]
        .map(|(name, r)| (name.to_owned(), r))
        .into();
        let world = World::new(BlockStateId(0), 1);
        let scene_defaults = SceneDefaults::default();
        let mut scene = Scene {
            camera: DVec3::ZERO,
            partial: 0.5,
            ..scene_defaults.scene(&world, &sprites)
        };

        // Double chest half draws standalone without overflowing STANDALONE_POS or reading neighbors.
        let mut chest_verts = Vec::new();
        renderer.render_state(&scene, 1, Mat4::IDENTITY, 0xFF, &mut chest_verts);
        assert!(
            !chest_verts.is_empty(),
            "double chest left half must draw standalone geometry"
        );

        // Standalone banner stays still (phase 0) regardless of game_time.
        let mut banner_t0 = Vec::new();
        renderer.render_state(&scene, 2, Mat4::IDENTITY, 0xFF, &mut banner_t0);
        assert!(
            !banner_t0.is_empty(),
            "banner must draw standalone geometry"
        );
        scene.game_time = 37;
        let mut banner_t37 = Vec::new();
        renderer.render_state(&scene, 2, Mat4::IDENTITY, 0xFF, &mut banner_t37);
        assert_eq!(
            banner_t0.iter().map(|v| v.pos).collect::<Vec<_>>(),
            banner_t37.iter().map(|v| v.pos).collect::<Vec<_>>(),
            "standalone banner phase must stay 0 across ticks"
        );

        // Standalone end gateway emits all six faces (24 vertices) with no beam.
        let mut gateway_verts = Vec::new();
        renderer.render_state(&scene, 3, Mat4::IDENTITY, 0xFF, &mut gateway_verts);
        assert_eq!(gateway_verts.len(), 24);
    }
}

#[cfg(test)]
#[path = "block_entity_render_tests.rs"]
mod cache_behavior_tests;

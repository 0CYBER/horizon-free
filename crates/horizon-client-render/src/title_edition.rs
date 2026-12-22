//! "RUST EDITION" under the classic title screen's logo.
//!
//! Vanilla's `textures/gui/title/edition.png` reads "JAVA EDITION". Horizon
//! never ships Mojang's art, so when vanilla 26.3's texture is detected at load
//! time it is replaced with a 3D render of Horizon's clean-room glyph geometry
//! (`rust_edition.obj`), shaded in the palette sampled from the player's own
//! texture and framed with a uniform 4-texel screen-space outline and inner
//! bridge seals matching vanilla's look at rest. When the `titleBannerMode`
//! Extra is enabled, leaving the main title screen idle past a minute wakes
//! subtle 3D tilt and/or rust oxidation. A resource pack's own `edition.png`
//! stays untouched.

use glam::DVec3;
use std::collections::HashMap;
use std::sync::OnceLock;

/// The vanilla atlas sprite.
pub const SPRITE: &str = "gui/title/edition";
/// Dynamic atlas slot updated when the 3D banner tilts away from neutral,
/// padded on all four sides so tilted extremes never clip at the edge.
pub const LIVE_SPRITE: &str = "horizon/edition-live";
pub const WIDTH: usize = 512;
pub const HEIGHT: usize = 64;
pub const LIVE_PAD: usize = 16;
pub const LIVE_WIDTH: usize = WIDTH + 2 * LIVE_PAD;
pub const LIVE_HEIGHT: usize = HEIGHT + 2 * LIVE_PAD;
/// Idle wait on the title screen before cursor parallax begins waking up.
pub const IDLE_DELAY_SECS: f32 = 60.0;
/// Ramp duration from `IDLE_DELAY_SECS` to full cursor parallax (3 minutes -> full at 4 minutes).
pub const IDLE_RAMP_SECS: f32 = 180.0;
/// Maximum interactive 3D tilt around the banner pivot.
pub const MAX_YAW_DEG: f32 = 3.2;
pub const MAX_PITCH_DEG: f32 = 2.5;

/// FNV-1a over the size and RGBA pixels of 26.3's edition.png.
const VANILLA: u64 = 0x4249_0538_6dfb_181f;

const SS: usize = 4;
const OUTLINE_RADIUS_SUB: usize = 4 * SS;

// Calibrated from vanilla 26.3 `edition.png`'s two orthogonal vanishing points
// VP1 = (262, -1445) and VP2 = (262, +588) against the baseline y = 42:
// FOCAL = sqrt((42 - (-1445)) * (588 - 42)), PITCH = atan((588 - 42) / FOCAL).
// WORLD_H and WORLD_D come from the front height and underside depth in 512x64.
const WORLD_H: f64 = 45.60;
const WORLD_D: f64 = 15.67;
const VP_X: f64 = 262.0;
const BASE_Y: f64 = 42.0;
const FOCAL: f64 = 901.06;
const PITCH_DEG: f64 = 31.21;

const OBJ_SOURCE: &str = include_str!("title_edition/rust_edition.obj");

type Rgba = [u8; 4];

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    if edge1 <= edge0 {
        return f32::from(x >= edge1);
    }
    let u = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    u * u * (3.0 - 2.0 * u)
}

#[derive(Clone, Copy, Default)]
struct ScreenPt {
    sx: f64,
    sy: f64,
    inv_z: f64,
    ox_inv_z: f64,
    oy_inv_z: f64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mtl {
    Face,
    Highlight,
    Rim,
    Extrusion,
    Edge,
}

impl Mtl {
    const ALL: [Self; 5] = [
        Self::Face,
        Self::Highlight,
        Self::Rim,
        Self::Extrusion,
        Self::Edge,
    ];

    fn idx(self) -> usize {
        self as usize
    }
}

const TEX_SIZE: usize = 16;
const TEX_GAP: usize = 3;
const TEX_WIDTH: usize = TEX_SIZE * 4 + TEX_GAP * 3;
const TEX_CELLS: usize = TEX_WIDTH * TEX_SIZE;
const RUST_SEED: u64 = 101;

/// Corrugated iron and creeping seam/drip oxidation map across "RUST"'s
/// `73x16` glyph grid. `"EDITION"` stays unoxidized vanilla stone.
pub struct RustTexture {
    seed: u64,
    palette: Palette,
    iron_col: [Rgba; TEX_CELLS],
    rust_col: [Rgba; TEX_CELLS],
    rust_lvl: [u8; TEX_CELLS],
    onset: [f32; TEX_CELLS],
}

/// Seed for [`RustTexture::generate`]: system clock at launch so each
/// session weathers uniquely, pinned in tests for determinism.
pub fn runtime_seed() -> u64 {
    #[cfg(test)]
    {
        RUST_SEED
    }
    #[cfg(not(test))]
    {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(RUST_SEED, |d| (d.as_nanos() as u64) ^ RUST_SEED)
    }
}

fn lerp_rgba(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let mix = |ca: u8, cb: u8| -> u8 {
        (f32::from(ca) + (f32::from(cb) - f32::from(ca)) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    [mix(a[0], b[0]), mix(a[1], b[1]), mix(a[2], b[2]), a[3]]
}

fn hash8(x: usize, y: usize, seed: u64) -> u8 {
    let mut h = (x as u64)
        .wrapping_mul(374_761_393)
        .wrapping_add((y as u64).wrapping_mul(668_265_263))
        .wrapping_add(seed.wrapping_mul(1_442_695_040_888_963_407));
    h = (h ^ (h >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h = (h ^ (h >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    ((h ^ (h >> 31)) & 0xff) as u8
}

fn noise8(x: usize, y: usize, seed: u64) -> u8 {
    let i = x / 4;
    let f = (x % 4) as u16;
    let a = u16::from(hash8(i, y, seed));
    let b = u16::from(hash8(i + 1, y, seed));
    ((a * (4 - f) + b * f) / 4) as u8
}

/// Derive the `73x16` glyph silhouette mask directly from `rust_edition.obj`'s
/// `+Z` front quads for `"RUST"`, keeping the mesh as the single source of truth.
fn rust_texel_mask() -> [bool; TEX_CELLS] {
    let m = mesh();
    let mut mask = [false; TEX_CELLS];
    for quad in &m.quads {
        if !quad.is_rust_word || !quad.idx.iter().all(|&i| m.verts[i].z.abs() < 1e-4) {
            continue;
        }
        let (mut ox0, mut ox1) = (f64::INFINITY, f64::NEG_INFINITY);
        let (mut oy0, mut oy1) = (f64::INFINITY, f64::NEG_INFINITY);
        for &i in &quad.idx {
            let v = m.verts[i];
            ox0 = ox0.min(v.x + VP_X);
            ox1 = ox1.max(v.x + VP_X);
            oy0 = oy0.min(v.y);
            oy1 = oy1.max(v.y);
        }
        let letter = (((0.5 * (ox0 + ox1) - 4.0) / 47.0).floor() as isize).clamp(0, 3) as usize;
        let base_x = 4.0 + letter as f64 * 47.0;
        let lx0 = (((ox0 - base_x) * 16.0 / 40.0).round() as isize).clamp(0, 16) as usize;
        let lx1 = (((ox1 - base_x) * 16.0 / 40.0).round() as isize).clamp(0, 16) as usize;
        let ty0 = (((WORLD_H - oy1) * 16.0 / WORLD_H).round() as isize).clamp(0, 16) as usize;
        let ty1 = (((WORLD_H - oy0) * 16.0 / WORLD_H).round() as isize).clamp(0, 16) as usize;
        let gx = letter * (TEX_SIZE + TEX_GAP);
        for y in ty0..ty1 {
            for lx in lx0..lx1 {
                mask[y * TEX_WIDTH + gx + lx] = true;
            }
        }
    }
    mask
}

impl RustTexture {
    pub fn generate(palette: Palette, seed: u64) -> Self {
        let mask = rust_texel_mask();
        let iron_hi = lerp_rgba(palette.face, palette.highlight, 0.30);
        let iron_base = palette.face;
        let iron_mid = lerp_rgba(palette.face, palette.rim, 0.40);
        let iron_dark = lerp_rgba(palette.face, palette.rim, 0.68);

        let rust_shades: [Rgba; 4] = [
            [195, 115, 78, 255],
            [180, 89, 47, 255],
            [156, 69, 30, 255],
            [132, 72, 47, 255],
        ];
        let stain_base = lerp_rgba(iron_base, rust_shades[0], 0.45);
        let stain_hi = lerp_rgba(iron_hi, rust_shades[0], 0.35);

        let mut rust_lvl = [0u8; TEX_CELLS];
        let mut drip_step = [0u8; TEX_CELLS];

        // Corrugated horizontal seams sit on `y % 3 == 0` so rust anchors inside grooves first.
        for y in (0..TEX_SIZE).step_by(3) {
            let sy = y + 1;
            for x in 0..TEX_WIDTH {
                if !mask[y * TEX_WIDTH + x] {
                    continue;
                }
                let n = noise8(x, sy, seed).max(if y == 0 { noise8(x, 0, seed) } else { 0 });
                if n > 112 {
                    let lvl = (2 + (u16::from(n - 112) * 4 / 143) as u8).min(5);
                    rust_lvl[y * TEX_WIDTH + x] = lvl;
                    for dx in [-1isize, 1] {
                        let nx = x as isize + dx;
                        if (0..TEX_WIDTH as isize).contains(&nx)
                            && mask[y * TEX_WIDTH + nx as usize]
                        {
                            let nidx = y * TEX_WIDTH + nx as usize;
                            rust_lvl[nidx] = rust_lvl[nidx].max(1);
                        }
                    }
                }
            }
        }

        // Gravity drips spawn from deep seam rust and creep downward across plate faces.
        for y in (0..TEX_SIZE - 1).step_by(3) {
            let sy = y + 1;
            for x in 0..TEX_WIDTH {
                let lvl = rust_lvl[y * TEX_WIDTH + x];
                if lvl < 4 || hash8(x, sy, seed ^ 0x1f7) >= 58 {
                    continue;
                }
                let dlen = if hash8(x, sy, seed ^ 0x1fd) < 160 {
                    2
                } else {
                    3
                };
                let mut cx = x;
                for s in 1..=dlen {
                    let cy = y + s;
                    if cy >= TEX_SIZE || !mask[cy * TEX_WIDTH + cx] {
                        break;
                    }
                    let dlvl = lvl.saturating_sub(s as u8).max(2);
                    let idx = cy * TEX_WIDTH + cx;
                    if dlvl > rust_lvl[idx] {
                        rust_lvl[idx] = dlvl;
                        if cy % 3 != 0 {
                            drip_step[idx] = s as u8;
                        }
                    }
                    if s == 1 {
                        for dx in [-1isize, 1] {
                            let nx = cx as isize + dx;
                            if (0..TEX_WIDTH as isize).contains(&nx)
                                && mask[cy * TEX_WIDTH + nx as usize]
                                && hash8(nx as usize, cy, seed ^ 0x259) < 180
                            {
                                let nidx = cy * TEX_WIDTH + nx as usize;
                                let flvl = dlvl.saturating_sub(1).max(1);
                                if flvl > rust_lvl[nidx] {
                                    rust_lvl[nidx] = flvl;
                                    if cy % 3 != 0 {
                                        drip_step[nidx] = s as u8;
                                    }
                                }
                            }
                        }
                    }
                    if hash8(cx, cy, seed ^ (0x2c5 + s as u64)) < 82 {
                        let step = if hash8(cx, cy, seed ^ 0x2cf) < 128 {
                            1
                        } else {
                            -1
                        };
                        let nx = cx as isize + step;
                        if (0..TEX_WIDTH as isize).contains(&nx)
                            && mask[cy * TEX_WIDTH + nx as usize]
                        {
                            cx = nx as usize;
                        }
                    }
                }
            }
        }

        let mut iron_col = [[0, 0, 0, 0]; TEX_CELLS];
        let mut rust_col = [[0, 0, 0, 0]; TEX_CELLS];
        let mut onset = [1.0f32; TEX_CELLS];

        for y in 0..TEX_SIZE {
            let sy = y + 1;
            for x in 0..TEX_WIDTH {
                let idx = y * TEX_WIDTH + x;
                if !mask[idx] {
                    continue;
                }
                let is_hi = y % 3 == 1 && noise8(x, sy + 19, seed) > 92;
                let base_iron = if y % 3 == 0 {
                    if noise8(x, sy, seed ^ 0x55) > 115 {
                        iron_dark
                    } else {
                        iron_mid
                    }
                } else if is_hi {
                    iron_hi
                } else {
                    iron_base
                };
                iron_col[idx] = base_iron;
                rust_col[idx] = match rust_lvl[idx] {
                    0 => base_iron,
                    1 => {
                        if is_hi {
                            stain_hi
                        } else {
                            stain_base
                        }
                    }
                    r => rust_shades[(r - 2).min(3) as usize],
                };
                let base_onset = match rust_lvl[idx] {
                    5 => 0.12,
                    4 => 0.24,
                    3 => 0.36,
                    2 => 0.48,
                    1 => 0.60,
                    _ => 1.0,
                };
                if rust_lvl[idx] > 0 {
                    let jitter = f32::from(hash8(x, y, seed ^ 0x411)) / 255.0 * 0.12;
                    let drip_lag = f32::from(drip_step[idx]) * 0.10;
                    onset[idx] = (base_onset + jitter + drip_lag).min(0.80);
                }
            }
        }

        Self {
            seed,
            palette,
            iron_col,
            rust_col,
            rust_lvl,
            onset,
        }
    }

    fn shade(&self, palette: Palette, mtl: Mtl, tx: usize, ty: usize, progress: f32) -> Rgba {
        let idx = ty * TEX_WIDTH + tx;
        let lvl = self.rust_lvl[idx];
        let groove_t = smoothstep(0.0, 0.32, progress);
        let local_t = if lvl == 0 {
            0.0
        } else {
            let start = self.onset[idx];
            smoothstep(start, (start + 0.20).min(1.0), progress)
        };
        let iron = lerp_rgba(palette.face, self.iron_col[idx], groove_t);
        let face_col = lerp_rgba(iron, self.rust_col[idx], local_t);
        match mtl {
            Mtl::Face => face_col,
            Mtl::Highlight => lerp_rgba(
                palette.highlight,
                lerp_rgba(face_col, palette.highlight, 0.60),
                groove_t.max(local_t),
            ),
            Mtl::Rim => {
                if lvl >= 3 {
                    lerp_rgba(
                        palette.rim,
                        lerp_rgba(palette.rim, [110, 52, 26, 255], 0.35),
                        local_t,
                    )
                } else {
                    palette.rim
                }
            }
            Mtl::Extrusion => {
                if lvl >= 3 {
                    lerp_rgba(
                        palette.extrusion,
                        lerp_rgba(palette.extrusion, [69, 40, 28, 255], 0.55),
                        local_t,
                    )
                } else {
                    palette.extrusion
                }
            }
            Mtl::Edge => {
                if lvl >= 3 {
                    lerp_rgba(
                        palette.edge,
                        lerp_rgba(palette.edge, [54, 24, 10, 255], 0.55),
                        local_t,
                    )
                } else {
                    palette.edge
                }
            }
        }
    }
}

/// Shades sampled from vanilla `edition.png` in each brightness band.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub highlight: [u8; 4],
    pub face: [u8; 4],
    pub rim: [u8; 4],
    pub extrusion: [u8; 4],
    pub edge: [u8; 4],
    pub outline: [u8; 4],
}

impl Palette {
    pub fn sample(pixels: &[u8]) -> Self {
        // Anti-aliased edges sit between vanilla's 6 flat shades; taking the modal
        // opaque pixel per luminance band recovers the exact palette without shipping it.
        let mut bands: [HashMap<Rgba, u32>; 6] = std::array::from_fn(|_| HashMap::new());
        for &p in pixels.as_chunks::<4>().0 {
            if p[3] < 255 {
                continue;
            }
            let band = match lum(p) {
                215.. => 0,
                170.. => 1,
                100.. => 2,
                45.. => 3,
                20.. => 4,
                _ => 5,
            };
            *bands[band].entry(p).or_default() += 1;
        }
        let mode = |band: &HashMap<Rgba, u32>, fallback: Rgba| {
            band.iter()
                .max_by_key(|&(p, count)| (*count, std::cmp::Reverse(*p)))
                .map_or(fallback, |(p, _)| *p)
        };
        let outline = mode(&bands[5], [0, 0, 0, 255]);
        let face = mode(&bands[1], [208, 197, 192, 255]);
        Self {
            highlight: mode(&bands[0], face),
            face,
            rim: mode(&bands[2], face),
            extrusion: mode(&bands[3], outline),
            edge: mode(&bands[4], outline),
            outline,
        }
    }

    fn color(self, mtl: Mtl) -> Rgba {
        match mtl {
            Mtl::Face => self.face,
            Mtl::Highlight => self.highlight,
            Mtl::Rim => self.rim,
            Mtl::Extrusion => self.extrusion,
            Mtl::Edge => self.edge,
        }
    }
}

/// Reusable rasterization buffers so live cursor-tilt frames avoid allocations.
#[derive(Default)]
pub struct Scratch {
    sw: usize,
    sh: usize,
    dirty_y0: usize,
    dirty_y1: usize,
    world_verts: Vec<DVec3>,
    proj: Vec<ScreenPt>,
    bridge_world: Vec<DVec3>,
    bridge_proj: Vec<ScreenPt>,
    zbuf: Vec<f32>,
    cbuf: Vec<Rgba>,
    outline_seed: Vec<u8>,
    horiz: Vec<u8>,
    outline: Vec<u8>,
    col_dist: Vec<u8>,
    stack: Vec<u32>,
    rust_lut_key: Option<(Palette, Palette, u64, u32)>,
    rust_lut: Vec<Rgba>,
}

impl Scratch {
    fn prepare(
        &mut self,
        vert_count: usize,
        bridge_vert_count: usize,
        width: usize,
        height: usize,
    ) {
        self.sw = width * SS;
        self.sh = height * SS;
        self.world_verts.resize(vert_count, DVec3::ZERO);
        self.proj.resize(vert_count, ScreenPt::default());
        self.bridge_world.resize(bridge_vert_count, DVec3::ZERO);
        self.bridge_proj
            .resize(bridge_vert_count, ScreenPt::default());

        // zbuf stores reverse-Z (1/z, 0 = empty). On resize clear the existing prefix
        // too; otherwise wipe only the previous frame's active y-band.
        let len = self.sw * self.sh;
        if self.zbuf.len() != len || self.col_dist.len() != self.sw {
            self.zbuf.fill(0.0);
            self.zbuf.resize(len, 0.0);
            self.cbuf.fill([0, 0, 0, 0]);
            self.cbuf.resize(len, [0, 0, 0, 0]);
            self.outline_seed.fill(0);
            self.outline_seed.resize(len, 0);
            self.horiz.fill(0);
            self.horiz.resize(len, 0);
            self.outline.fill(0);
            self.outline.resize(len, 0);
            self.col_dist.resize(self.sw, 0);
            self.dirty_y0 = 0;
            self.dirty_y1 = 0;
        } else if self.dirty_y0 < self.dirty_y1 {
            let start = self.dirty_y0 * self.sw;
            let end = self.dirty_y1 * self.sw;
            self.zbuf[start..end].fill(0.0);
            self.cbuf[start..end].fill([0, 0, 0, 0]);
            self.outline_seed[start..end].fill(0);
            self.horiz[start..end].fill(0);
            self.outline[start..end].fill(0);
        }
    }

    fn tri_bounds(
        &self,
        a: ScreenPt,
        b: ScreenPt,
        c: ScreenPt,
    ) -> Option<(usize, usize, usize, usize)> {
        let min_x = a.sx.min(b.sx).min(c.sx).floor().max(0.0);
        let max_x = a.sx.max(b.sx).max(c.sx).ceil().min((self.sw - 1) as f64);
        let min_y = a.sy.min(b.sy).min(c.sy).floor().max(0.0);
        let max_y = a.sy.max(b.sy).max(c.sy).ceil().min((self.sh - 1) as f64);
        if min_x > max_x || min_y > max_y {
            return None;
        }
        Some((
            min_x as usize,
            max_x as usize,
            min_y as usize,
            max_y as usize,
        ))
    }

    #[inline(always)]
    fn raster_tri_with(
        &mut self,
        a: ScreenPt,
        mut b: ScreenPt,
        mut c: ScreenPt,
        mut plot: impl FnMut(&mut Self, usize, ScreenPt, ScreenPt, ScreenPt, f64, f64, f64, f64),
    ) {
        let mut area = edge_fn(a.sx, a.sy, b.sx, b.sy, c.sx, c.sy);
        if area.abs() < 1e-9 {
            return;
        }
        if area < 0.0 {
            std::mem::swap(&mut b, &mut c);
            area = -area;
        }
        let Some((min_x, max_x, min_y, max_y)) = self.tri_bounds(a, b, c) else {
            return;
        };

        let inv_area = 1.0 / area;
        let dw0_dx = -(c.sy - b.sy);
        let dw1_dx = -(a.sy - c.sy);
        let dw2_dx = -(b.sy - a.sy);
        let px0 = min_x as f64 + 0.5;
        let sw = self.sw;

        for y in min_y..=max_y {
            let py = y as f64 + 0.5;
            let mut w0 = edge_fn(b.sx, b.sy, c.sx, c.sy, px0, py);
            let mut w1 = edge_fn(c.sx, c.sy, a.sx, a.sy, px0, py);
            let mut w2 = edge_fn(a.sx, a.sy, b.sx, b.sy, px0, py);
            let row_idx = y * sw;
            for x in min_x..=max_x {
                if w0 >= -1e-6 && w1 >= -1e-6 && w2 >= -1e-6 {
                    plot(self, row_idx + x, a, b, c, w0, w1, w2, inv_area);
                }
                w0 += dw0_dx;
                w1 += dw1_dx;
                w2 += dw2_dx;
            }
        }
    }

    // Bake the 5 x 1,168 shade LUT once per (palette, tex_palette, seed, rust) step instead
    // of evaluating smoothstep/lerp on every covered subpixel.
    fn ensure_rust_lut(&mut self, palette: Palette, tex: &RustTexture, rust: f32) {
        let key = (palette, tex.palette, tex.seed, rust.to_bits());
        let total = Mtl::ALL.len() * TEX_CELLS;
        if self.rust_lut_key != Some(key) || self.rust_lut.len() != total {
            self.rust_lut.resize(total, [0, 0, 0, 0]);
            for mtl in Mtl::ALL {
                let base = mtl.idx() * TEX_CELLS;
                for ty in 0..TEX_SIZE {
                    for tx in 0..TEX_WIDTH {
                        let idx = ty * TEX_WIDTH + tx;
                        self.rust_lut[base + idx] = tex.shade(palette, mtl, tx, ty, rust);
                    }
                }
            }
            self.rust_lut_key = Some(key);
        }
    }

    fn raster_tri(&mut self, a: ScreenPt, b: ScreenPt, c: ScreenPt, col: Rgba) {
        self.raster_tri_with(a, b, c, |s, idx, a, b, c, w0, w1, w2, inv_area| {
            // Reverse-Z (1/z) avoids per-subpixel division on flat stone faces.
            let inv_z = ((w0 * a.inv_z + w1 * b.inv_z + w2 * c.inv_z) * inv_area) as f32;
            if inv_z > s.zbuf[idx] {
                s.zbuf[idx] = inv_z;
                s.cbuf[idx] = col;
                s.outline_seed[idx] = 1;
            }
        });
    }

    fn raster_tri_oxidized(&mut self, tri: [ScreenPt; 3], nudge: [f64; 2], mtl_base: usize) {
        self.raster_tri_with(
            tri[0],
            tri[1],
            tri[2],
            |s, idx, a, b, c, w0, w1, w2, inv_area| {
                let inv_z64 = (w0 * a.inv_z + w1 * b.inv_z + w2 * c.inv_z) * inv_area;
                let inv_z = inv_z64 as f32;
                if inv_z > s.zbuf[idx] {
                    let depth = 1.0 / inv_z64;
                    let ox =
                        (w0 * a.ox_inv_z + w1 * b.ox_inv_z + w2 * c.ox_inv_z) * inv_area * depth
                            + nudge[0];
                    let oy =
                        (w0 * a.oy_inv_z + w1 * b.oy_inv_z + w2 * c.oy_inv_z) * inv_area * depth
                            + nudge[1];
                    // "RUST" glyphs in rust_edition.obj: left margin 4, width 40, gap 7 (stride 47).
                    let letter = (((ox - 4.0) / 47.0).floor() as isize).clamp(0, 3) as usize;
                    let lx = (((ox - (4.0 + letter as f64 * 47.0)) * 16.0 / 40.0).floor() as isize)
                        .clamp(0, 15) as usize;
                    let tx = letter * (TEX_SIZE + TEX_GAP) + lx;
                    let ty =
                        (((WORLD_H - oy) * 16.0 / WORLD_H).floor() as isize).clamp(0, 15) as usize;
                    s.zbuf[idx] = inv_z;
                    s.cbuf[idx] = s.rust_lut[mtl_base + ty * TEX_WIDTH + tx];
                    s.outline_seed[idx] = 1;
                }
            },
        );
    }

    fn raster_mask_tri(&mut self, a: ScreenPt, b: ScreenPt, c: ScreenPt) {
        self.raster_tri_with(a, b, c, |s, idx, _, _, _, _, _, _, _| {
            s.outline_seed[idx] = 1;
        });
    }

    /// Uniform 4.0-texel Chebyshev (`L_inf`) silhouette dilation via separable
    /// horizontal + row-major vertical 1D distance passes.
    fn dilate_chebyshev(&mut self) {
        let (sw, y0, y1) = (self.sw, self.dirty_y0, self.dirty_y1);
        if y0 >= y1 {
            return;
        }
        let r_plus_1 = OUTLINE_RADIUS_SUB + 1;
        for y in y0..y1 {
            let row = &self.outline_seed[y * sw..(y + 1) * sw];
            if !row.iter().any(|&s| s != 0) {
                continue;
            }
            let out_row = &mut self.horiz[y * sw..(y + 1) * sw];
            let mut rem = 0usize;
            for (&s, o) in row.iter().zip(out_row.iter_mut()) {
                if s != 0 {
                    rem = r_plus_1;
                }
                if rem > 0 {
                    *o = 1;
                    rem -= 1;
                }
            }
            rem = 0;
            for (&s, o) in row.iter().rev().zip(out_row.iter_mut().rev()) {
                if s != 0 {
                    rem = r_plus_1;
                }
                if rem > 0 {
                    *o = 1;
                    rem -= 1;
                }
            }
        }

        let r_plus_1_u8 = r_plus_1 as u8;
        self.col_dist.fill(0);
        for y in y0..y1 {
            let start = y * sw;
            let hrow = &self.horiz[start..start + sw];
            let orow = &mut self.outline[start..start + sw];
            for ((&h, o), d) in hrow.iter().zip(orow.iter_mut()).zip(&mut self.col_dist) {
                let next = if h != 0 {
                    r_plus_1_u8
                } else {
                    d.saturating_sub(1)
                };
                *d = next;
                if next != 0 {
                    *o = 1;
                }
            }
        }
        self.col_dist.fill(0);
        for y in (y0..y1).rev() {
            let start = y * sw;
            let hrow = &self.horiz[start..start + sw];
            let orow = &mut self.outline[start..start + sw];
            for ((&h, o), d) in hrow.iter().zip(orow.iter_mut()).zip(&mut self.col_dist) {
                let next = if h != 0 {
                    r_plus_1_u8
                } else {
                    d.saturating_sub(1)
                };
                *d = next;
                if next != 0 {
                    *o = 1;
                }
            }
        }
    }

    /// Mark exterior background as `2` in `outline` via scanline-span flood fill so
    /// closed counters and internal stroke pockets (`R`, `D`, `O`, `E-D`, `I-T-I`)
    /// stay `< 2` and fill cleanly.
    fn fill_counters_sub(&mut self) {
        let (sw, y0, y1) = (self.sw, self.dirty_y0, self.dirty_y1);
        if sw == 0 || y0 >= y1 {
            return;
        }
        self.stack.clear();
        let mut push_if_zero = |x: usize, y: usize| {
            if self.outline[y * sw + x] == 0 {
                self.stack.push(((y as u32) << 16) | (x as u32));
            }
        };
        for x in 0..sw {
            push_if_zero(x, y0);
            if y1 - 1 > y0 {
                push_if_zero(x, y1 - 1);
            }
        }
        for y in (y0 + 1)..(y1 - 1) {
            push_if_zero(0, y);
            if sw > 1 {
                push_if_zero(sw - 1, y);
            }
        }

        while let Some(packed) = self.stack.pop() {
            let x = (packed & 0xffff) as usize;
            let y = (packed >> 16) as usize;
            let row = y * sw;
            if self.outline[row + x] != 0 {
                continue;
            }
            let mut lx = x;
            while lx > 0 && self.outline[row + lx - 1] == 0 {
                lx -= 1;
            }
            let mut span_above = false;
            let mut span_below = false;
            let has_above = y > y0;
            let has_below = y + 1 < y1;
            let mut cx = lx;
            while cx < sw && self.outline[row + cx] == 0 {
                self.outline[row + cx] = 2;
                if has_above {
                    let up_zero = self.outline[(y - 1) * sw + cx] == 0;
                    if !span_above && up_zero {
                        self.stack.push((((y - 1) as u32) << 16) | (cx as u32));
                        span_above = true;
                    } else if span_above && !up_zero {
                        span_above = false;
                    }
                }
                if has_below {
                    let dn_zero = self.outline[(y + 1) * sw + cx] == 0;
                    if !span_below && dn_zero {
                        self.stack.push((((y + 1) as u32) << 16) | (cx as u32));
                        span_below = true;
                    } else if span_below && !dn_zero {
                        span_below = false;
                    }
                }
                cx += 1;
            }
        }
    }

    fn downsample(&self, width: usize, height: usize) -> Vec<u8> {
        let mut out = vec![0u8; width * height * 4];
        let samples = (SS * SS) as u32;
        let y_start = self.dirty_y0 / SS;
        let y_end = (self.dirty_y1 / SS).min(height);
        for y in y_start..y_end {
            for x in 0..width {
                let mut sr = 0u32;
                let mut sg = 0u32;
                let mut sb = 0u32;
                let mut sa = 0u32;
                for sy in 0..SS {
                    let row = (y * SS + sy) * self.sw + x * SS;
                    for p in &self.cbuf[row..row + SS] {
                        let a = u32::from(p[3]);
                        sr += u32::from(p[0]) * a;
                        sg += u32::from(p[1]) * a;
                        sb += u32::from(p[2]) * a;
                        sa += a;
                    }
                }
                if let Some(nz) = std::num::NonZeroU32::new(sa) {
                    let half = nz.get() / 2;
                    let dst = &mut out[(y * width + x) * 4..][..4];
                    dst[0] = ((sr + half) / nz) as u8;
                    dst[1] = ((sg + half) / nz) as u8;
                    dst[2] = ((sb + half) / nz) as u8;
                    dst[3] = ((sa + samples / 2) / samples).min(255) as u8;
                }
            }
        }
        out
    }
}

struct Quad {
    mtl: Mtl,
    idx: [usize; 4],
    is_rust_word: bool,
    nudge: [f64; 2],
}

struct Mesh {
    verts: Vec<DVec3>,
    quads: Vec<Quad>,
    bridge_verts: Vec<DVec3>,
    bridge_quads: Vec<[usize; 4]>,
}

impl Mesh {
    fn parse(text: &str) -> Self {
        let parsed = horizon_assets::obj::parse_obj(text).expect("built-in rust_edition.obj");
        let mut verts = Vec::new();
        let mut vert_map: HashMap<[u32; 3], usize> = HashMap::new();
        let mut quads = Vec::with_capacity(parsed.faces.len());
        for face in parsed.faces {
            let mtl = match face.material.as_str() {
                "highlight" => Mtl::Highlight,
                "rim" => Mtl::Rim,
                "extrusion" => Mtl::Extrusion,
                "edge" => Mtl::Edge,
                _ => Mtl::Face,
            };
            let idx = face.vertices.map(|v| {
                let key = v
                    .position
                    .map(|c| if c == 0.0 { 0.0f32 } else { c }.to_bits());
                *vert_map.entry(key).or_insert_with(|| {
                    let i = verts.len();
                    verts.push(DVec3::new(
                        f64::from(v.position[0]),
                        f64::from(v.position[1]),
                        f64::from(v.position[2]),
                    ));
                    i
                })
            });
            // "RUST" sits left of the word gap (x < 195). Extruded side/top/bottom faces lie
            // on exact grid edges, so nudge 1e-3 inward along -normal to keep floor() inside the glyph.
            let is_rust_word = idx.iter().all(|&i| verts[i].x + VP_X < 195.0);
            let p0 = verts[idx[0]];
            let p1 = verts[idx[1]];
            let p2 = verts[idx[2]];
            let n = (p1 - p0).cross(p2 - p0);
            let len = n.length();
            let nudge = if len > 1e-9 {
                [-n.x / len * 1e-3, -n.y / len * 1e-3]
            } else {
                [0.0, 0.0]
            };
            quads.push(Quad {
                mtl,
                idx,
                is_rust_word,
                nudge,
            });
        }

        // Silhouette-only 3D boxes matching the connected black pockets in vanilla's
        // "EDITION": I1/I2 inner stroke fills (stopping inside their serifs) and
        // the upper bridge joining the second "I" to the top-left of "O". Keeping them
        // separate from visible faces preserves clean letter geometry in `rust_edition.obj`.
        let mut bridge_verts = Vec::new();
        let mut bridge_quads = Vec::new();
        for (x_base, width, grid_w, rx0, ry0, rx1, ry1) in [
            (304.0, 24.0, 10.0, 1.0, 4.0, 9.0, 12.0),
            (383.0, 24.0, 10.0, 1.0, 4.0, 9.0, 12.0),
            (415.0, 40.0, 16.0, 0.0, 0.0, 4.0, 4.0),
        ] {
            push_bridge_box(
                &mut bridge_verts,
                &mut bridge_quads,
                x_base,
                width,
                grid_w,
                [rx0, ry0, rx1, ry1],
            );
        }

        Self {
            verts,
            quads,
            bridge_verts,
            bridge_quads,
        }
    }
}

fn push_bridge_box(
    verts: &mut Vec<DVec3>,
    quads: &mut Vec<[usize; 4]>,
    x_base: f64,
    width: f64,
    grid_w: f64,
    [rx0, ry0, rx1, ry1]: [f64; 4],
) {
    let sx = width / grid_w;
    let sy = WORLD_H / 16.0;
    let x0 = (x_base + rx0 * sx) - VP_X;
    let x1 = (x_base + rx1 * sx) - VP_X;
    let y1 = (16.0 - ry0) * sy;
    let y0 = (16.0 - ry1) * sy;
    let z0 = -WORLD_D;
    let z1 = 0.0;

    let base = verts.len();
    verts.extend_from_slice(&[
        DVec3::new(x0, y0, z1), // 0: front-bottom-left
        DVec3::new(x1, y0, z1), // 1: front-bottom-right
        DVec3::new(x1, y1, z1), // 2: front-top-right
        DVec3::new(x0, y1, z1), // 3: front-top-left
        DVec3::new(x0, y0, z0), // 4: back-bottom-left
        DVec3::new(x1, y0, z0), // 5: back-bottom-right
        DVec3::new(x1, y1, z0), // 6: back-top-right
        DVec3::new(x0, y1, z0), // 7: back-top-left
    ]);
    for face in [
        [0, 1, 2, 3], // +Z front
        [5, 4, 7, 6], // -Z back
        [4, 5, 1, 0], // -Y bottom
        [3, 2, 6, 7], // +Y top
        [4, 0, 3, 7], // -X left
        [1, 5, 6, 2], // +X right
    ] {
        quads.push(face.map(|i| base + i));
    }
}

fn mesh() -> &'static Mesh {
    static MESH: OnceLock<Mesh> = OnceLock::new();
    MESH.get_or_init(|| Mesh::parse(OBJ_SOURCE))
}

fn lum(p: Rgba) -> u32 {
    (u32::from(p[0]) + u32::from(p[1]) + u32::from(p[2])) / 3
}

/// The banner rebuilt to read "RUST EDITION", or `None` when the texture is
/// not vanilla's (a resource pack's own).
pub fn rust_edition(width: u32, height: u32, pixels: &[u8]) -> Option<Vec<u8>> {
    rust_edition_with_palette(width, height, pixels).map(|(rgba, _)| rgba)
}

/// Like [`rust_edition`], also returning the sampled vanilla [`Palette`] for
/// live interactive 3D rendering on the title screen.
pub fn rust_edition_with_palette(
    width: u32,
    height: u32,
    pixels: &[u8],
) -> Option<(Vec<u8>, Palette)> {
    if fingerprint(width, height, pixels) != VANILLA {
        return None;
    }
    let palette = Palette::sample(pixels);
    let mut scratch = Scratch::default();
    let rgba = render_pose(palette, 0.0, 0.0, &mut scratch);
    Some((rgba, palette))
}

static LIVE_UPLOAD_EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Invalidate cached live-banner uploads across active title screens when a
/// renderer or device rebuild clears runtime atlas slots.
pub fn reset_live_uploads() {
    LIVE_UPLOAD_EPOCH.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

pub fn live_upload_epoch() -> u64 {
    LIVE_UPLOAD_EPOCH.load(std::sync::atomic::Ordering::Relaxed)
}

/// Reactivity weight in `[0.0, 1.0]` for the title screen's 3D parallax:
/// holds completely still for `IDLE_DELAY_SECS` before easing smoothly into motion.
pub fn reactivity(idle_secs: f32) -> f32 {
    if !idle_secs.is_finite() {
        return 0.0;
    }
    smoothstep(IDLE_DELAY_SECS, IDLE_DELAY_SECS + IDLE_RAMP_SECS, idle_secs)
}

/// Idle oxidation progress in `[0.0, 1.0]` for `"RUST"`, holding purely clean
/// vanilla stone for `IDLE_DELAY_SECS` before creeping organically over `1 -> 4 min`.
pub fn oxidation(elapsed_secs: f32) -> f32 {
    reactivity(elapsed_secs)
}

#[derive(Clone, Copy)]
struct RenderTarget {
    width: usize,
    height: usize,
    pad: usize,
}

/// Render the clean-room 3D `"RUST EDITION"` mesh at `(yaw_deg, pitch_deg)`
/// into a 512x64 RGBA buffer using `palette`.
pub fn render_pose(
    palette: Palette,
    yaw_deg: f32,
    pitch_deg: f32,
    scratch: &mut Scratch,
) -> Vec<u8> {
    render_into(
        palette,
        yaw_deg,
        pitch_deg,
        RenderTarget {
            width: WIDTH,
            height: HEIGHT,
            pad: 0,
        },
        0.0,
        None,
        scratch,
    )
}

/// Render the padded `LIVE_WIDTH`x`LIVE_HEIGHT` variant used for interactive
/// cursor parallax so tilted extremes keep a clean transparent border.
pub fn render_live_pose(
    palette: Palette,
    yaw_deg: f32,
    pitch_deg: f32,
    scratch: &mut Scratch,
) -> Vec<u8> {
    render_live_pose_oxidized(palette, yaw_deg, pitch_deg, 0.0, None, scratch)
}

/// Like [`render_live_pose`], also creeping [`RustTexture`] oxidation across
/// `"RUST"` according to `rust` in `[0.0, 1.0]` while keeping `"EDITION"` stone.
pub fn render_live_pose_oxidized(
    palette: Palette,
    yaw_deg: f32,
    pitch_deg: f32,
    rust: f32,
    texture: Option<&RustTexture>,
    scratch: &mut Scratch,
) -> Vec<u8> {
    render_into(
        palette,
        yaw_deg,
        pitch_deg,
        RenderTarget {
            width: LIVE_WIDTH,
            height: LIVE_HEIGHT,
            pad: LIVE_PAD,
        },
        rust.clamp(0.0, 1.0),
        texture,
        scratch,
    )
}

fn render_into(
    palette: Palette,
    yaw_deg: f32,
    pitch_deg: f32,
    target: RenderTarget,
    rust: f32,
    texture: Option<&RustTexture>,
    scratch: &mut Scratch,
) -> Vec<u8> {
    let m = mesh();
    scratch.prepare(
        m.verts.len(),
        m.bridge_verts.len(),
        target.width,
        target.height,
    );
    let oxidizing = if rust > 0.0
        && let Some(tex) = texture
    {
        scratch.ensure_rust_lut(palette, tex, rust);
        true
    } else {
        false
    };

    let (sin0, cos0) = PITCH_DEG.to_radians().sin_cos();
    let cam_pos = DVec3::new(0.0, -FOCAL * sin0, FOCAL * cos0);

    let yaw_rad = f64::from(yaw_deg).to_radians();
    let dpitch_rad = f64::from(pitch_deg).to_radians();
    let (sy, cy) = yaw_rad.sin_cos();
    let (sp, cp) = dpitch_rad.sin_cos();
    let pad_f = target.pad as f64;

    let transform = |raw: &[DVec3], world: &mut [DVec3], proj: &mut [ScreenPt]| {
        // Pivot around the mesh midpoint so yaw/pitch swing the ends symmetrically.
        const PY: f64 = WORLD_H * 0.5;
        const PZ: f64 = -WORLD_D * 0.5;
        for ((&v, w), p) in raw.iter().zip(world.iter_mut()).zip(proj.iter_mut()) {
            let x = v.x;
            let y = v.y - PY;
            let z = v.z - PZ;
            let x1 = x * cy + z * sy;
            let z1 = -x * sy + z * cy;
            let y2 = y * cp - z1 * sp;
            let z2 = y * sp + z1 * cp;
            let wv = DVec3::new(x1, y2 + PY, z2 + PZ);
            *w = wv;

            let y_cam = wv.y * cos0 + wv.z * sin0;
            let z_cam = FOCAL + wv.y * sin0 - wv.z * cos0;
            let inv_z = 1.0 / z_cam;
            *p = ScreenPt {
                sx: (VP_X + pad_f + FOCAL * wv.x * inv_z) * SS as f64,
                sy: (BASE_Y + pad_f - FOCAL * y_cam * inv_z) * SS as f64,
                inv_z,
                ox_inv_z: (v.x + VP_X) * inv_z,
                oy_inv_z: v.y * inv_z,
            };
        }
    };

    transform(&m.verts, &mut scratch.world_verts, &mut scratch.proj);
    transform(
        &m.bridge_verts,
        &mut scratch.bridge_world,
        &mut scratch.bridge_proj,
    );

    let (mut min_sy, mut max_sy) = (f64::INFINITY, f64::NEG_INFINITY);
    for p in scratch.proj.iter().chain(&scratch.bridge_proj) {
        min_sy = min_sy.min(p.sy);
        max_sy = max_sy.max(p.sy);
    }
    if min_sy <= max_sy {
        // +2 subpixels leaves empty top/bottom rows so the span flood-fill wraps around.
        let pad_sub = (OUTLINE_RADIUS_SUB + 2) as f64;
        let raw_y0 = (min_sy - pad_sub).floor().max(0.0) as usize;
        let raw_y1 = ((max_sy + pad_sub).ceil() as usize + 1).min(scratch.sh);
        scratch.dirty_y0 = (raw_y0 / SS) * SS;
        scratch.dirty_y1 = (raw_y1.div_ceil(SS) * SS).min(scratch.sh);
    } else {
        scratch.dirty_y0 = 0;
        scratch.dirty_y1 = 0;
    }

    for quad in &m.quads {
        let p0 = scratch.world_verts[quad.idx[0]];
        let p1 = scratch.world_verts[quad.idx[1]];
        let p2 = scratch.world_verts[quad.idx[2]];
        let n = (p1 - p0).cross(p2 - p0);
        if n.dot(cam_pos - p0) <= 0.0 {
            continue;
        }
        let s = [
            scratch.proj[quad.idx[0]],
            scratch.proj[quad.idx[1]],
            scratch.proj[quad.idx[2]],
            scratch.proj[quad.idx[3]],
        ];
        if oxidizing && quad.is_rust_word {
            let mtl_base = quad.mtl.idx() * TEX_CELLS;
            scratch.raster_tri_oxidized([s[0], s[1], s[2]], quad.nudge, mtl_base);
            scratch.raster_tri_oxidized([s[0], s[2], s[3]], quad.nudge, mtl_base);
        } else {
            let col = palette.color(quad.mtl);
            scratch.raster_tri(s[0], s[1], s[2], col);
            scratch.raster_tri(s[0], s[2], s[3], col);
        }
    }

    for &idx in &m.bridge_quads {
        let p0 = scratch.bridge_world[idx[0]];
        let p1 = scratch.bridge_world[idx[1]];
        let p2 = scratch.bridge_world[idx[2]];
        let n = (p1 - p0).cross(p2 - p0);
        if n.dot(cam_pos - p0) <= 0.0 {
            continue;
        }
        let s = [
            scratch.bridge_proj[idx[0]],
            scratch.bridge_proj[idx[1]],
            scratch.bridge_proj[idx[2]],
            scratch.bridge_proj[idx[3]],
        ];
        scratch.raster_mask_tri(s[0], s[1], s[2]);
        scratch.raster_mask_tri(s[0], s[2], s[3]);
    }

    scratch.dilate_chebyshev();
    scratch.fill_counters_sub();

    let start = scratch.dirty_y0 * scratch.sw;
    let end = scratch.dirty_y1 * scratch.sw;
    for (c, &o) in scratch.cbuf[start..end]
        .iter_mut()
        .zip(&scratch.outline[start..end])
    {
        // outline marks exterior = 2, so != 2 covers both dilated outline (1) and sealed counters (0).
        if o != 2 && c[3] == 0 {
            *c = palette.outline;
        }
    }

    scratch.downsample(target.width, target.height)
}

fn edge_fn(ax: f64, ay: f64, bx: f64, by: f64, px: f64, py: f64) -> f64 {
    (bx - ax) * (py - ay) - (by - ay) * (px - ax)
}

fn fingerprint(width: u32, height: u32, pixels: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let bytes = width.to_le_bytes().into_iter().chain(height.to_le_bytes());
    for b in bytes.chain(pixels.iter().copied()) {
        hash = (hash ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    const VANILLA_FACE: Rgba = [208, 197, 192, 255];

    fn test_palette() -> Palette {
        Palette {
            highlight: [226, 216, 213, 255],
            face: VANILLA_FACE,
            rim: [153, 147, 145, 255],
            extrusion: [61, 57, 56, 255],
            edge: [45, 42, 42, 255],
            outline: [0, 0, 0, 255],
        }
    }

    fn pixel(pixels: &[u8], x: usize, y: usize) -> Rgba {
        let i = (y * WIDTH + x) * 4;
        [pixels[i], pixels[i + 1], pixels[i + 2], pixels[i + 3]]
    }

    #[test]
    fn only_vanilla_is_rebuilt() {
        let dummy = vec![0u8; WIDTH * HEIGHT * 4];
        assert!(rust_edition(WIDTH as u32, HEIGHT as u32, &dummy).is_none());
        assert!(rust_edition_with_palette(WIDTH as u32, HEIGHT as u32, &dummy).is_none());
    }

    #[test]
    fn mesh_loads_clean_room_obj() {
        let m = mesh();
        assert_eq!(m.verts.len(), 718);
        assert_eq!(m.quads.len(), 474);
        assert_eq!(m.bridge_verts.len(), 24);
        assert_eq!(m.bridge_quads.len(), 18);
    }

    #[test]
    fn neutral_render_matches_vanilla_layout() {
        let palette = test_palette();
        let mut scratch = Scratch::default();
        let out = render_pose(palette, 0.0, 0.0, &mut scratch);
        assert_eq!(out.len(), WIDTH * HEIGHT * 4);

        // Both words are drawn with an open gap between RUST and EDITION.
        let col_opaque = |x: usize| (0..HEIGHT).any(|y| pixel(&out, x, y)[3] > 0);
        assert!((20..40).any(&col_opaque), "RUST missing");
        assert!((220..490).any(&col_opaque), "EDITION missing");
        assert!(
            (192..=203).all(|x| !col_opaque(x)),
            "word gap should remain transparent"
        );

        // Vanilla draws only the top 56 rows (`14 / 16` of 64); nothing should clip below row 55.
        assert!(out[WIDTH * 56 * 4..].iter().all(|&b| b == 0));

        // Closed inner counters stay filled (never transparent holes): R's shallow bowl
        // is filled by its bar's 3D underside, and D/O's deeper counters show outline.
        assert_eq!(pixel(&out, 21, 16)[3], 255, "R bowl opaque");
        for (x, y) in [(276, 26), (435, 26)] {
            assert_eq!(pixel(&out, x, y), palette.outline, "counter ({x}, {y})");
        }

        // Highlights and rim exist on the 3D faces, and outline has uniform ~4 px thickness above and below.
        let px_list = out.as_chunks::<4>().0;
        assert!(px_list.contains(&palette.highlight), "highlight missing");
        assert!(px_list.contains(&palette.rim), "rim missing");

        let top_outline = (0..20)
            .filter(|&y| {
                let p = pixel(&out, 12, y);
                p[3] > 128 && lum(p) < 20
            })
            .count();
        let bot_outline = (45..56)
            .filter(|&y| {
                let p = pixel(&out, 12, y);
                p[3] > 128 && lum(p) < 20
            })
            .count();
        assert!(
            (3..=5).contains(&top_outline) && (3..=5).contains(&bot_outline),
            "outline asymmetry: top={top_outline}, bot={bot_outline}"
        );
    }

    #[test]
    fn tilted_poses_fit_within_visible_bounds() {
        let palette = test_palette();
        let mut scratch = Scratch::default();
        let neutral = render_live_pose(palette, 0.0, 0.0, &mut scratch);
        let px = |buf: &[u8], x: usize, y: usize| -> Rgba {
            let i = (y * LIVE_WIDTH + x) * 4;
            [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
        };

        for (yaw, pitch) in [
            (-MAX_YAW_DEG, 0.0),
            (MAX_YAW_DEG, 0.0),
            (0.0, -MAX_PITCH_DEG),
            (0.0, MAX_PITCH_DEG),
            (MAX_YAW_DEG, MAX_PITCH_DEG),
            (-MAX_YAW_DEG, -MAX_PITCH_DEG),
            (MAX_YAW_DEG, -MAX_PITCH_DEG),
            (-MAX_YAW_DEG, MAX_PITCH_DEG),
        ] {
            let out = render_live_pose(palette, yaw, pitch, &mut scratch);
            assert_eq!(out.len(), LIVE_WIDTH * LIVE_HEIGHT * 4);
            assert_ne!(out, neutral, "pose ({yaw}, {pitch}) matched neutral");
            assert!(
                (0..LIVE_WIDTH)
                    .all(|x| px(&out, x, 0)[3] == 0 && px(&out, x, LIVE_HEIGHT - 1)[3] == 0),
                "pose ({yaw}, {pitch}) touched vertical borders"
            );
            assert!(
                (0..LIVE_HEIGHT)
                    .all(|y| px(&out, 0, y)[3] == 0 && px(&out, LIVE_WIDTH - 1, y)[3] == 0),
                "pose ({yaw}, {pitch}) touched horizontal borders"
            );
        }
    }

    #[test]
    fn reactivity_idle_ramp() {
        assert_eq!(reactivity(0.0), 0.0);
        assert_eq!(reactivity(60.0), 0.0);
        let mid = reactivity(150.0);
        assert!((mid - 0.5).abs() < 1e-5, "expected ~0.5 at 150s, got {mid}");
        assert_eq!(reactivity(240.0), 1.0);
        assert_eq!(reactivity(400.0), 1.0);
    }

    #[test]
    fn samples_all_six_palette_bands() {
        let h_px = [230u8, 224, 220, 255];
        let f_px = [184u8, 178, 176, 255];
        let r_px = [132u8, 128, 126, 255];
        let x_px = [58u8, 54, 52, 255];
        let e_px = [32u8, 30, 28, 255];
        let o_px = [9u8, 8, 7, 255];
        let skip = [250u8, 0, 0, 254];
        let mut pixels = Vec::new();
        for p in [h_px, f_px, r_px, x_px, e_px, o_px, skip, skip] {
            pixels.extend_from_slice(&p);
        }
        let p = Palette::sample(&pixels);
        assert_eq!(p.highlight, h_px);
        assert_eq!(p.face, f_px);
        assert_eq!(p.rim, r_px);
        assert_eq!(p.extrusion, x_px);
        assert_eq!(p.edge, e_px);
        assert_eq!(p.outline, o_px);
    }

    #[test]
    fn oxidation_curve_ramps_over_1_to_4_minutes() {
        assert_eq!(oxidation(0.0), 0.0);
        assert_eq!(oxidation(60.0), 0.0);
        let mid = oxidation(150.0);
        assert!((mid - 0.5).abs() < 1e-5, "expected ~0.5 at 150s, got {mid}");
        assert_eq!(oxidation(240.0), 1.0);
        assert_eq!(oxidation(400.0), 1.0);
    }

    #[test]
    fn oxidation_zero_matches_clean_stone() {
        let palette = test_palette();
        let tex = RustTexture::generate(palette, runtime_seed());
        let mut scratch = Scratch::default();
        let clean = render_live_pose(palette, 1.5, -1.0, &mut scratch);
        let zero = render_live_pose_oxidized(palette, 1.5, -1.0, 0.0, Some(&tex), &mut scratch);
        assert_eq!(clean, zero);
    }

    #[test]
    fn oxidation_rusts_only_rust_word_organically() {
        let palette = test_palette();
        let tex = RustTexture::generate(palette, runtime_seed());
        let mut scratch = Scratch::default();
        let px = |buf: &[u8], x: usize, y: usize| -> Rgba {
            let i = (y * LIVE_WIDTH + x) * 4;
            [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
        };
        let count_rust = |buf: &[u8]| -> usize {
            (0..LIVE_HEIGHT)
                .flat_map(|y| (LIVE_PAD..LIVE_PAD + 195).map(move |x| px(buf, x, y)))
                .filter(|p| p[3] == 255 && p[0] > p[2] + 35)
                .count()
        };

        let s0 = render_live_pose_oxidized(palette, 0.0, 0.0, 0.0, Some(&tex), &mut scratch);
        let s25 = render_live_pose_oxidized(palette, 0.0, 0.0, 0.25, Some(&tex), &mut scratch);
        let s60 = render_live_pose_oxidized(palette, 0.0, 0.0, 0.60, Some(&tex), &mut scratch);
        let s100 = render_live_pose_oxidized(palette, 0.0, 0.0, 1.0, Some(&tex), &mut scratch);

        // "EDITION" stays identical vanilla stone regardless of oxidation.
        for y in 0..LIVE_HEIGHT {
            for x in (208 + LIVE_PAD)..LIVE_WIDTH {
                assert_eq!(
                    px(&s100, x, y),
                    px(&s0, x, y),
                    "EDITION changed at ({x}, {y})"
                );
            }
        }

        // Corrugated grooves alter "RUST" early, and warm rust blooms progressively.
        assert_ne!(s25, s0);
        let r0 = count_rust(&s0);
        let r25 = count_rust(&s25);
        let r60 = count_rust(&s60);
        let r100 = count_rust(&s100);
        assert_eq!(r0, 0);
        assert!(
            r25 < r60 && r60 < r100 && r100 > 100,
            "expected monotonic bloom: r25={r25}, r60={r60}, r100={r100}"
        );

        // Tilted fully oxidized extreme keeps a clean transparent border.
        let tilted = render_live_pose_oxidized(
            palette,
            MAX_YAW_DEG,
            MAX_PITCH_DEG,
            1.0,
            Some(&tex),
            &mut scratch,
        );
        assert!(count_rust(&tilted) > 100);
        assert!(
            (0..LIVE_WIDTH)
                .all(|x| px(&tilted, x, 0)[3] == 0 && px(&tilted, x, LIVE_HEIGHT - 1)[3] == 0)
        );
        assert!(
            (0..LIVE_HEIGHT)
                .all(|y| px(&tilted, 0, y)[3] == 0 && px(&tilted, LIVE_WIDTH - 1, y)[3] == 0)
        );
    }

    #[test]
    fn prepared_vanilla_edition() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/horizon-client")
            .join(horizon_core::VANILLA_VERSION)
            .join("assets/minecraft/textures/gui/title/edition.png");
        let Ok((w, h, pixels)) = crate::hud::decode(&path) else {
            return;
        };
        let (out, palette) =
            rust_edition_with_palette(w, h, &pixels).expect("vanilla's edition.png");
        assert_eq!(out.len(), WIDTH * HEIGHT * 4);
        assert_eq!(palette.face, VANILLA_FACE);
        let ordered = [
            palette.highlight,
            palette.face,
            palette.rim,
            palette.extrusion,
            palette.edge,
            palette.outline,
        ];
        assert!(ordered.iter().all(|c| c[3] == 255));
        assert!(ordered.windows(2).all(|w| lum(w[0]) > lum(w[1])));
        // Check `"EDITION"` opaque silhouette overlap against vanilla `edition.png`.
        let (mut inter, mut uni) = (0usize, 0usize);
        for y in 0..HEIGHT {
            for x in 208..WIDTH {
                let i = (y * WIDTH + x) * 4;
                let a = out[i + 3] > 0;
                let b = pixels[i + 3] > 0;
                inter += usize::from(a && b);
                uni += usize::from(a || b);
            }
        }
        assert!(
            uni > 0 && inter * 100 >= uni * 95,
            "EDITION IoU {inter}/{uni}"
        );
        let mut edited = pixels.clone();
        edited[3] ^= 1;
        assert!(rust_edition(w, h, &edited).is_none());
    }

    #[test]
    fn rust_lut_cache_tracks_texture_generation_palette() {
        let out_pal = Palette::sample(&[]);
        let dark_pal = Palette {
            highlight: [60, 60, 60, 255],
            face: [40, 40, 40, 255],
            rim: [25, 25, 25, 255],
            extrusion: [15, 15, 15, 255],
            edge: [10, 10, 10, 255],
            outline: [0, 0, 0, 255],
        };
        let dark_tex = RustTexture::generate(dark_pal, RUST_SEED);
        let light_tex = RustTexture::generate(out_pal, RUST_SEED);
        let mut scratch = Scratch::default();
        let _ = render_live_pose_oxidized(out_pal, 0.0, 0.0, 0.25, Some(&dark_tex), &mut scratch);
        let reused =
            render_live_pose_oxidized(out_pal, 0.0, 0.0, 0.25, Some(&light_tex), &mut scratch);
        let fresh = render_live_pose_oxidized(
            out_pal,
            0.0,
            0.0,
            0.25,
            Some(&light_tex),
            &mut Scratch::default(),
        );
        assert_eq!(reused, fresh);
    }
}

//! Vertex light and colour of model quads, following `BlockModelLighter`
//! (smooth light and ambient occlusion, including the partial-face weights)
//! and `ModelBlockRenderer`'s integer colour arithmetic (`ARGB.gray`,
//! `scaleRGB`, `multiply`).
use super::{Info, InfoTable, Padded, pi};
use crate::models::catalog::QuadShape;
use horizon_assets::model::Direction as D;

/// `LightCoordsUtil.FULL_BRIGHT`.
pub(super) const FULL_BRIGHT: u32 = 0x00F0_00F0;

/// Per-state AO and light facts read on every neighbour sample inside
/// [`ambient_occlusion`], packed into a single byte so the full block-state
/// table (~28 KiB) fits in L1D cache instead of striding across `Info` (~3 MiB).
///
/// Bit layout:
/// - bits 0..4: `emission` (`0..=15`)
/// - bit 4: `shade_is_dark` (`0.2` when set, `1.0` when clear)
/// - bit 5: `permeable` (`isLightPermeable`)
/// - bit 6: `solid` (`isSolidRender`)
/// - bit 7: `emissive` (`emissiveRendering`)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct AoInfo(u8);

impl AoInfo {
    const EMISSION_MASK: u8 = 0x0F;
    const SHADE_DARK: u8 = 1 << 4;
    const PERMEABLE: u8 = 1 << 5;
    const SOLID: u8 = 1 << 6;
    const EMISSIVE: u8 = 1 << 7;

    /// Packs `info` into one byte when `emission <= 15` and `shade` is one of
    /// vanilla's two `getShadeBrightness` values (`0.2` or `1.0`). Returns
    /// `None` otherwise so the caller falls back to reading full `Info`.
    pub(super) fn from_info(info: &Info) -> Option<Self> {
        if info.emission > 15 {
            return None;
        }
        let shade_dark = if info.shade.to_bits() == 0.2f32.to_bits() {
            Self::SHADE_DARK
        } else if info.shade.to_bits() == 1.0f32.to_bits() {
            0
        } else {
            return None;
        };
        let bits = info.emission
            | shade_dark
            | if info.permeable { Self::PERMEABLE } else { 0 }
            | if info.solid { Self::SOLID } else { 0 }
            | if info.emissive { Self::EMISSIVE } else { 0 };
        Some(Self(bits))
    }

    /// Builds the compact AO table for all states in `info`, or returns an empty
    /// vector if any state cannot be represented losslessly in one byte.
    pub(super) fn build_table(info: &[Info]) -> Vec<Self> {
        let mut table = Vec::with_capacity(info.len());
        for state in info {
            let Some(packed) = Self::from_info(state) else {
                return Vec::new();
            };
            table.push(packed);
        }
        table
    }

    #[inline]
    pub(super) const fn emission(self) -> u8 {
        self.0 & Self::EMISSION_MASK
    }

    #[cfg(test)]
    const fn shade(self) -> f32 {
        if self.0 & Self::SHADE_DARK != 0 {
            0.2
        } else {
            1.0
        }
    }

    #[inline]
    pub(super) const fn permeable(self) -> bool {
        self.0 & Self::PERMEABLE != 0
    }

    #[inline]
    pub(super) const fn solid(self) -> bool {
        self.0 & Self::SOLID != 0
    }

    #[inline]
    pub(super) const fn emissive(self) -> bool {
        self.0 & Self::EMISSIVE != 0
    }

    /// Which of a corner's four samples are dark, one bit each in their order.
    #[inline]
    const fn corner([a, b, c, d]: [Self; 4]) -> usize {
        const fn dark(s: AoInfo) -> usize {
            ((s.0 / AoInfo::SHADE_DARK) & 1) as usize
        }
        dark(a) | dark(b) << 1 | dark(c) << 2 | dark(d) << 3
    }

    /// `LightCoordsUtil.getLightCoords` from a stored light byte (`sky << 4 | block`).
    #[inline]
    pub(super) fn packed_coords(self, packed: u8) -> u32 {
        if self.emissive() {
            return FULL_BRIGHT;
        }
        let block = u32::from((packed & 15).max(self.emission()));
        block << 4 | u32::from(packed >> 4) << 20
    }
}

/// `CardinalLighting.DEFAULT`/`NETHER` by face.
pub(super) const fn cardinal(nether: bool, face: D) -> f32 {
    match face {
        D::Down if nether => 0.9,
        D::Up if nether => 0.9,
        D::Down => 0.5,
        D::Up => 1.0,
        D::North | D::South => 0.8,
        D::West | D::East => 0.6,
    }
}
/// A face's brightness when a shader pack lights the faces (`Mesher::shader_pack_lighting`): no
/// directional shading, every face at the dimension's up-face value (1.0, the Nether's 0.9).
/// Our probe pack's Iris 1.11.7 values fit this: 0.9 on every Nether face, 1.0 in the overworld.
pub(super) const fn pack_flat(nether: bool) -> f32 {
    cardinal(nether, D::Up)
}
/// The normals of `D`'s variants, in the order [`ADJACENCY`] is indexed by.
const NORMALS: [[i32; 3]; 6] = [
    [0, -1, 0],
    [0, 1, 0],
    [0, 0, -1],
    [0, 0, 1],
    [-1, 0, 0],
    [1, 0, 0],
];
fn normal(face: D) -> [i32; 3] {
    NORMALS[face as usize]
}
pub(super) fn step(p: [i32; 3], face: D) -> [i32; 3] {
    let n = normal(face);
    [p[0] + n[0], p[1] + n[1], p[2] + n[2]]
}
/// The block state of the padded cell at index `i` (see `pi`, `step_index`).
#[inline]
pub(super) fn state_at<'a>(pad: &Padded, info: &'a InfoTable, i: usize) -> &'a Info {
    &info[pad.blocks[i] as usize]
}
/// `LightCoordsUtil.getLightCoords`: light at `p` as seen through `state`
/// (block level << 4 | sky level << 20).
pub(super) fn coords(pad: &Padded, state: &Info, p: [i32; 3]) -> u32 {
    packed_coords(state, pad.light[pi(p[0], p[1], p[2])])
}
/// `coords` of the cell at index `i`, as seen through `state`.
#[inline]
pub(super) fn coords_at(pad: &Padded, state: &Info, i: usize) -> u32 {
    packed_coords(state, pad.light[i])
}
/// `coords` of a stored light byte (sky level << 4 | block level).
pub(super) fn packed_coords(state: &Info, packed: u8) -> u32 {
    if state.emissive {
        return FULL_BRIGHT;
    }
    let block = u32::from((packed & 15).max(state.emission));
    block << 4 | u32::from(packed >> 4) << 20
}
/// `LightCoordsUtil.max`.
pub(super) fn max_coords(a: u32, b: u32) -> u32 {
    (a >> 4 & 15).max(b >> 4 & 15) << 4 | (a >> 20 & 15).max(b >> 20 & 15) << 20
}
/// `LightCoordsUtil.lightCoordsWithEmission` (a quad's element light emission), with
/// NeoForge's separate block and sky minimums: `[emission; 2]` is vanilla's.
pub(super) fn with_min(coords: u32, [block, sky]: [u8; 2]) -> u32 {
    if block == 0 && sky == 0 {
        return coords;
    }
    (coords >> 4 & 15).max(u32::from(block)) << 4 | (coords >> 20 & 15).max(u32::from(sky)) << 20
}
/// `LightCoordsUtil.smoothBlend`'s first half, on a face's eight samples at once
/// (each corner's blend takes three of them): unless the centre is dark, zero
/// samples take the centre and samples without sky light borrow the centre's sky.
/// Coords hold the sky level in bits 20..24 and the block level from bit 4 on, past
/// bit 8 where a mod's emission is above 15 (`packed_coords`).
#[inline]
fn lift_dark(samples: [u32; 8], center: u32) -> [u32; 8] {
    if center >> 20 & 15 <= 2 && center >> 4 & 15 <= 2 {
        return samples;
    }
    samples.map(|n| {
        let sky = if n >> 20 & 15 == 0 {
            center & 0x00FF_0000
        } else {
            0
        };
        if n == 0 { center } else { n | sky }
    })
}
/// `LightCoordsUtil.smoothBlend`'s second half: the mean of three lifted samples
/// and the centre.
#[inline]
const fn blend(a: u32, b: u32, c: u32, center: u32) -> u32 {
    (a + b + c + center) >> 2 & 0x00FF_00FF
}
/// `LightCoordsUtil.smoothWeightedBlend` (Java float sums and int narrowing).
fn weighted_blend(c: [u32; 4], w: [f32; 4]) -> u32 {
    let channel = |shift: u32| {
        let v = |i: usize| (c[i] >> shift & 0xFF) as f32 * w[i];
        (v(0) + v(1) + v(2) + v(3)) as i32 as u32 & 0xFF
    };
    channel(0) | channel(16) << 16
}
/// `ARGB.gray` channel: `Mth.floor(brightness * 255)`. Without the `floorf`
/// call x86-64's baseline instruction set makes of `f32::floor`: truncation,
/// one lower where that rounded a negative value up (saturating as `as` does).
pub(super) const fn gray(brightness: f32) -> i32 {
    let v = brightness * 255.0;
    let whole = v as i32;
    if whole as f32 > v {
        whole.saturating_sub(1)
    } else {
        whole
    }
}
/// One channel of `ARGB.scaleRGB(color, float)`.
pub(super) const fn scale(channel: i32, by: f32) -> i32 {
    let scaled = (channel as f32 * by) as i32;
    if scaled < 0 {
        0
    } else if scaled > 255 {
        255
    } else {
        scaled
    }
}
/// A grey level times each of `tint`'s channels (`0xRRGGBB`), as `ARGB.multiply`
/// (`a * b / 255`), packed as the vertex colour (red in the low byte, opaque).
/// The three products sit in 16-bit lanes of one word, so they take one
/// multiplication; `(x + 1 + (x >> 8)) >> 8` is `x / 255` for every `x < 65535`.
#[inline]
pub(super) const fn tinted(gray: u32, tint: u32) -> u32 {
    debug_assert!(gray <= 255);
    let tint = tint as u64;
    let lanes = tint >> 16 & 0xFF | (tint & 0xFF00) << 8 | (tint & 0xFF) << 32;
    let x = lanes * gray as u64;
    let q = (x + 0x0001_0001_0001 + (x >> 8 & 0x00FF_00FF_00FF)) >> 8;
    0xFF00_0000 | (q >> 16 & 0x00FF_0000 | q >> 8 & 0xFF00 | q & 0xFF) as u32
}
/// `ARGB.gray(brightness)` scaled by a face's directional shade, where the four
/// samples of a corner are each vanilla's 0.2 or 1.0: the sixteen results, worked
/// out by [`gray`] and [`scale`] themselves.
pub(super) struct Shade {
    /// The face's directional shade.
    pub by: f32,
    /// `gray(by)`.
    pub gray: i32,
    /// By the corner's dark samples ([`AoInfo::corner`]).
    levels: [u8; 16],
}
impl Shade {
    const fn new(by: f32) -> Self {
        let mut levels = [0; 16];
        let mut i = 0;
        while i < 16 {
            levels[i] = scale(gray(CORNER_BRIGHTNESS[i]), by) as u8;
            i += 1;
        }
        Self {
            by,
            gray: gray(by),
            levels,
        }
    }
    /// The shade of `face`: [`cardinal`]'s, [`pack_flat`]'s with a shader pack
    /// lighting the faces, and none for a quad that is not `shaded`.
    #[inline]
    pub(super) fn of(nether: bool, face: D, shaded: bool, pack: bool) -> &'static Self {
        static SHADES: [[Shade; 7]; 2] = [shades(false), shades(true)];
        static NONE: Shade = Shade::new(1.0);
        let row = &SHADES[usize::from(nether)];
        match (shaded, pack) {
            (false, _) => &NONE,
            (true, true) => &row[6],
            (true, false) => &row[face as usize],
        }
    }
}
/// `Shade`s by face, then the shader pack's.
const fn shades(nether: bool) -> [Shade; 7] {
    [
        Shade::new(cardinal(nether, D::Down)),
        Shade::new(cardinal(nether, D::Up)),
        Shade::new(cardinal(nether, D::North)),
        Shade::new(cardinal(nether, D::South)),
        Shade::new(cardinal(nether, D::West)),
        Shade::new(cardinal(nether, D::East)),
        Shade::new(pack_flat(nether)),
    ]
}
/// The mean of a corner's four shades by which of them are dark
/// ([`AoInfo::corner`]), added in vanilla's order.
const CORNER_BRIGHTNESS: [f32; 16] = {
    const fn shade(dark: usize, sample: usize) -> f32 {
        if dark >> sample & 1 != 0 { 0.2 } else { 1.0 }
    }
    let mut out = [0.0; 16];
    let mut i = 0;
    while i < 16 {
        out[i] = (shade(i, 0) + shade(i, 1) + shade(i, 2) + shade(i, 3)) * 0.25;
        i += 1;
    }
    out
};
// SizeInfo indices into the face shape.
const DOWN: u8 = 0;
const UP: u8 = 1;
const NORTH: u8 = 2;
const SOUTH: u8 = 3;
const WEST: u8 = 4;
const EAST: u8 = 5;
const FLIP_DOWN: u8 = 6;
const FLIP_UP: u8 = 7;
const FLIP_NORTH: u8 = 8;
const FLIP_SOUTH: u8 = 9;
const FLIP_WEST: u8 = 10;
const FLIP_EAST: u8 = 11;
struct Adjacency {
    corners: [D; 4],
    /// Face-shape factor pairs for each vertex's four corner weights.
    weights: [[u8; 8]; 4],
    /// Output vertex for each of the four computed corners.
    remap: [usize; 4],
}
const fn adjacency(face: D) -> Adjacency {
    use D::*;
    match face {
        Down => Adjacency {
            corners: [West, East, North, South],
            weights: [
                [
                    FLIP_WEST, SOUTH, FLIP_WEST, FLIP_SOUTH, WEST, FLIP_SOUTH, WEST, SOUTH,
                ],
                [
                    FLIP_WEST, NORTH, FLIP_WEST, FLIP_NORTH, WEST, FLIP_NORTH, WEST, NORTH,
                ],
                [
                    FLIP_EAST, NORTH, FLIP_EAST, FLIP_NORTH, EAST, FLIP_NORTH, EAST, NORTH,
                ],
                [
                    FLIP_EAST, SOUTH, FLIP_EAST, FLIP_SOUTH, EAST, FLIP_SOUTH, EAST, SOUTH,
                ],
            ],
            remap: [0, 1, 2, 3],
        },
        Up => Adjacency {
            corners: [East, West, North, South],
            weights: [
                [
                    EAST, SOUTH, EAST, FLIP_SOUTH, FLIP_EAST, FLIP_SOUTH, FLIP_EAST, SOUTH,
                ],
                [
                    EAST, NORTH, EAST, FLIP_NORTH, FLIP_EAST, FLIP_NORTH, FLIP_EAST, NORTH,
                ],
                [
                    WEST, NORTH, WEST, FLIP_NORTH, FLIP_WEST, FLIP_NORTH, FLIP_WEST, NORTH,
                ],
                [
                    WEST, SOUTH, WEST, FLIP_SOUTH, FLIP_WEST, FLIP_SOUTH, FLIP_WEST, SOUTH,
                ],
            ],
            remap: [2, 3, 0, 1],
        },
        North => Adjacency {
            corners: [Up, Down, East, West],
            weights: [
                [UP, FLIP_WEST, UP, WEST, FLIP_UP, WEST, FLIP_UP, FLIP_WEST],
                [UP, FLIP_EAST, UP, EAST, FLIP_UP, EAST, FLIP_UP, FLIP_EAST],
                [
                    DOWN, FLIP_EAST, DOWN, EAST, FLIP_DOWN, EAST, FLIP_DOWN, FLIP_EAST,
                ],
                [
                    DOWN, FLIP_WEST, DOWN, WEST, FLIP_DOWN, WEST, FLIP_DOWN, FLIP_WEST,
                ],
            ],
            remap: [3, 0, 1, 2],
        },
        South => Adjacency {
            corners: [West, East, Down, Up],
            weights: [
                [UP, FLIP_WEST, FLIP_UP, FLIP_WEST, FLIP_UP, WEST, UP, WEST],
                [
                    DOWN, FLIP_WEST, FLIP_DOWN, FLIP_WEST, FLIP_DOWN, WEST, DOWN, WEST,
                ],
                [
                    DOWN, FLIP_EAST, FLIP_DOWN, FLIP_EAST, FLIP_DOWN, EAST, DOWN, EAST,
                ],
                [UP, FLIP_EAST, FLIP_UP, FLIP_EAST, FLIP_UP, EAST, UP, EAST],
            ],
            remap: [0, 1, 2, 3],
        },
        West => Adjacency {
            corners: [Up, Down, North, South],
            weights: [
                [
                    UP, SOUTH, UP, FLIP_SOUTH, FLIP_UP, FLIP_SOUTH, FLIP_UP, SOUTH,
                ],
                [
                    UP, NORTH, UP, FLIP_NORTH, FLIP_UP, FLIP_NORTH, FLIP_UP, NORTH,
                ],
                [
                    DOWN, NORTH, DOWN, FLIP_NORTH, FLIP_DOWN, FLIP_NORTH, FLIP_DOWN, NORTH,
                ],
                [
                    DOWN, SOUTH, DOWN, FLIP_SOUTH, FLIP_DOWN, FLIP_SOUTH, FLIP_DOWN, SOUTH,
                ],
            ],
            remap: [3, 0, 1, 2],
        },
        East => Adjacency {
            corners: [Down, Up, North, South],
            weights: [
                [
                    FLIP_DOWN, SOUTH, FLIP_DOWN, FLIP_SOUTH, DOWN, FLIP_SOUTH, DOWN, SOUTH,
                ],
                [
                    FLIP_DOWN, NORTH, FLIP_DOWN, FLIP_NORTH, DOWN, FLIP_NORTH, DOWN, NORTH,
                ],
                [
                    FLIP_UP, NORTH, FLIP_UP, FLIP_NORTH, UP, FLIP_NORTH, UP, NORTH,
                ],
                [
                    FLIP_UP, SOUTH, FLIP_UP, FLIP_SOUTH, UP, FLIP_SOUTH, UP, SOUTH,
                ],
            ],
            remap: [1, 2, 3, 0],
        },
    }
}
const ADJACENCY: [Adjacency; 6] = [
    adjacency(D::Down),
    adjacency(D::Up),
    adjacency(D::North),
    adjacency(D::South),
    adjacency(D::West),
    adjacency(D::East),
];
/// `prepareQuadFlat` for a quad without a cull face: light from the
/// neighbour when the quad is flush with the face (cubic), else from the block
/// itself. `shape` is the quad's baked [`QuadShape`].
pub(super) fn flat_shaped(
    pad: &Padded,
    own: &Info,
    pos: [i32; 3],
    face: D,
    shape: &QuadShape,
) -> u32 {
    let at = if shape.cubic(own.full) {
        step(pos, face)
    } else {
        pos
    };
    coords(pad, own, at)
}
/// Where `tesselateFlat` reads the light of a quad of a block at `pos`: the
/// neighbour on its cull face, else `prepareQuadFlat`'s choice (the neighbour
/// when the quad is cubic, else the block itself). `full` is the block's
/// `isCollisionShapeFullBlock`.
pub(super) fn flat_position(
    pos: [i32; 3],
    positions: &[[f32; 3]; 4],
    face: D,
    cull: Option<D>,
    full: bool,
) -> [i32; 3] {
    match cull {
        Some(d) => step(pos, d),
        None if QuadShape::new(positions, face).cubic(full) => step(pos, face),
        None => pos,
    }
}
/// A face's AO sample offsets from the sample base, in `pi` index space, so a
/// sample is `base + offset` rather than a `pi` per coordinate triple.
struct Samples {
    /// The four corners (`adjacency`'s).
    corners: [isize; 4],
    /// Each corner stepped out of the face (the permeability sample).
    out: [isize; 4],
    /// Corner `a` stepped toward corner `b`.
    diagonal: [[isize; 4]; 4],
    /// `step(pos, face)` from the block's own cell.
    step: isize,
}
const fn samples(face: D) -> Samples {
    let mut corners = [0isize; 4];
    let mut out = [0isize; 4];
    let mut diagonal = [[0isize; 4]; 4];
    let step = super::step_index(NORMALS[face as usize]);
    let mut i = 0;
    while i < 4 {
        let c = super::step_index(NORMALS[ADJACENCY[face as usize].corners[i] as usize]);
        corners[i] = c;
        out[i] = c + step;
        let mut j = 0;
        while j < 4 {
            diagonal[i][j] =
                c + super::step_index(NORMALS[ADJACENCY[face as usize].corners[j] as usize]);
            j += 1;
        }
        i += 1;
    }
    Samples {
        corners,
        out,
        diagonal,
        step,
    }
}
const SAMPLES: [Samples; 6] = [
    samples(D::Down),
    samples(D::Up),
    samples(D::North),
    samples(D::South),
    samples(D::West),
    samples(D::East),
];
trait AoTable: Copy {
    type Entry: Copy;
    /// What a corner's four shades come to: enough for its brightness and grey level.
    type Corner: Copy;
    fn state_at(self, pad: &Padded, i: usize) -> Self::Entry;
    /// A corner's four samples, in the order vanilla adds their shades.
    fn corner(samples: [Self::Entry; 4]) -> Self::Corner;
    /// The mean of the four shades.
    fn brightness(corner: Self::Corner) -> f32;
    /// `ARGB.gray` of that mean, scaled by the face's shade.
    fn gray(corner: Self::Corner, shade: &Shade) -> i32;
    fn permeable(entry: Self::Entry) -> bool;
    fn solid(entry: Self::Entry) -> bool;
    fn coords(entry: Self::Entry, packed: u8) -> u32;
}

impl AoTable for &[AoInfo] {
    type Entry = AoInfo;
    type Corner = usize;

    #[inline]
    fn state_at(self, pad: &Padded, i: usize) -> AoInfo {
        self[pad.blocks[i] as usize]
    }

    #[inline]
    fn corner(samples: [AoInfo; 4]) -> usize {
        AoInfo::corner(samples)
    }

    #[inline]
    fn brightness(corner: usize) -> f32 {
        static BRIGHTNESS: [f32; 16] = CORNER_BRIGHTNESS;
        BRIGHTNESS[corner & 15]
    }

    #[inline]
    fn gray(corner: usize, shade: &Shade) -> i32 {
        i32::from(shade.levels[corner & 15])
    }

    #[inline]
    fn permeable(entry: AoInfo) -> bool {
        entry.permeable()
    }

    #[inline]
    fn solid(entry: AoInfo) -> bool {
        entry.solid()
    }

    #[inline]
    fn coords(entry: AoInfo, packed: u8) -> u32 {
        entry.packed_coords(packed)
    }
}

impl<'a> AoTable for &'a InfoTable {
    type Entry = &'a Info;
    type Corner = f32;

    #[inline]
    fn state_at(self, pad: &Padded, i: usize) -> &'a Info {
        state_at(pad, self, i)
    }

    #[inline]
    fn corner([a, b, c, d]: [&'a Info; 4]) -> f32 {
        (a.shade + b.shade + c.shade + d.shade) * 0.25
    }

    #[inline]
    fn brightness(corner: f32) -> f32 {
        corner
    }

    #[inline]
    fn gray(corner: f32, shade: &Shade) -> i32 {
        scale(gray(corner), shade.by)
    }

    #[inline]
    fn permeable(entry: &'a Info) -> bool {
        entry.permeable
    }

    #[inline]
    fn solid(entry: &'a Info) -> bool {
        entry.solid
    }

    #[inline]
    fn coords(entry: &'a Info, packed: u8) -> u32 {
        packed_coords(entry, packed)
    }
}

/// A quad's four vertices lit by [`ambient_occlusion`], by vertex index.
pub(super) struct Lit {
    /// Ambient occlusion brightness, before `ARGB.gray`.
    pub brightness: [f32; 4],
    /// `ARGB.gray(brightness)` scaled by the face's shade.
    pub gray: [i32; 4],
    /// Smooth light coords.
    pub coords: [u32; 4],
}

#[inline]
fn compute_ao<T: AoTable>(
    pad: &Padded,
    table: T,
    own: T::Entry,
    pos: [i32; 3],
    shape: &QuadShape,
    face: D,
    full: bool,
    shade: &Shade,
) -> Lit {
    let samples = &SAMPLES[face as usize];
    let cubic = shape.cubic(full);
    // The block's own cell and the sample base (the neighbour when the quad is
    // cubic): every corner and diagonal is a constant step from it.
    let cell = pi(pos[0], pos[1], pos[2]) as isize;
    let base = if cubic { cell + samples.step } else { cell };
    let adjacency = &ADJACENCY[face as usize];
    let corner = |i: usize| base + samples.corners[i];
    let sample = |i: isize| {
        let i = i as usize;
        let s = table.state_at(pad, i);
        (T::coords(s, pad.light[i]), s)
    };
    let (light0, shade0) = sample(corner(0));
    let (light1, shade1) = sample(corner(1));
    let (light2, shade2) = sample(corner(2));
    let (light3, shade3) = sample(corner(3));
    let permeable = |i: usize| T::permeable(table.state_at(pad, (base + samples.out[i]) as usize));
    let (p0, p1, p2, p3) = (permeable(0), permeable(1), permeable(2), permeable(3));
    let diagonal = |a: usize, b: usize, open: bool| {
        if open {
            sample(base + samples.diagonal[a][b])
        } else {
            (light0, shade0)
        }
    };
    let (light02, shade02) = diagonal(0, 2, p2 || p0);
    let (light03, shade03) = diagonal(0, 3, p3 || p0);
    let (light12, shade12) = diagonal(1, 2, p2 || p1);
    let (light13, shade13) = diagonal(1, 3, p3 || p1);
    let next = (cell + samples.step) as usize;
    let next_state = table.state_at(pad, next);
    let light_center = if cubic || !T::solid(next_state) {
        T::coords(next_state, pad.light[next])
    } else {
        T::coords(own, pad.light[cell as usize])
    };
    // For a cubic quad `next_state` is already the state at `base`.
    let shade_center = if cubic { next_state } else { own };
    let corners = [
        T::corner([shade3, shade0, shade03, shade_center]),
        T::corner([shade2, shade0, shade02, shade_center]),
        T::corner([shade2, shade1, shade12, shade_center]),
        T::corner([shade3, shade1, shade13, shade_center]),
    ];
    let [
        light0,
        light1,
        light2,
        light3,
        light02,
        light03,
        light12,
        light13,
    ] = lift_dark(
        [
            light0, light1, light2, light3, light02, light03, light12, light13,
        ],
        light_center,
    );
    let blended = [
        blend(light3, light0, light03, light_center),
        blend(light2, light0, light02, light_center),
        blend(light2, light1, light12, light_center),
        blend(light3, light1, light13, light_center),
    ];
    let mut lit = Lit {
        brightness: [0.0; 4],
        gray: [0; 4],
        coords: [0; 4],
    };
    if shape.partial {
        let ao = corners.map(T::brightness);
        for (k, &vertex) in adjacency.remap.iter().enumerate() {
            let f = |i: usize| shape.bounds[adjacency.weights[k][i] as usize];
            let w = [f(0) * f(1), f(2) * f(3), f(4) * f(5), f(6) * f(7)];
            let brightness =
                (ao[0] * w[0] + ao[1] * w[1] + ao[2] * w[2] + ao[3] * w[3]).clamp(0.0, 1.0);
            lit.brightness[vertex] = brightness;
            lit.gray[vertex] = scale(gray(brightness), shade.by);
            lit.coords[vertex] = weighted_blend(blended, w);
        }
    } else {
        for (k, &vertex) in adjacency.remap.iter().enumerate() {
            lit.brightness[vertex] = T::brightness(corners[k]);
            lit.gray[vertex] = T::gray(corners[k], shade);
            lit.coords[vertex] = blended[k];
        }
    }
    lit
}

/// `prepareQuadAmbientOcclusion`: per-vertex AO brightness, grey level and smooth
/// light coords, reading the L1-resident 1-byte [`AoInfo`] table.
pub(super) fn ambient_occlusion(
    pad: &Padded,
    ao_info: &[AoInfo],
    own: AoInfo,
    pos: [i32; 3],
    shape: &QuadShape,
    face: D,
    full: bool,
    shade: &Shade,
) -> Lit {
    compute_ao(pad, ao_info, own, pos, shape, face, full, shade)
}

/// Fallback [`ambient_occlusion`] reading full [`Info`] when any block state
/// has a `shade` outside `{0.2, 1.0}` or `emission > 15`.
pub(super) fn ambient_occlusion_full(
    pad: &Padded,
    info: &InfoTable,
    own: &Info,
    pos: [i32; 3],
    shape: &QuadShape,
    face: D,
    shade: &Shade,
) -> Lit {
    compute_ao(pad, info, own, pos, shape, face, own.full, shade)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ao_offsets_match_coordinate_samples_at_section_edges() {
        // Explicit coordinate directions, without NORMALS, ADJACENCY or step_index.
        let (down, up, north, south, west, east) = (
            [0, -1, 0],
            [0, 1, 0],
            [0, 0, -1],
            [0, 0, 1],
            [-1, 0, 0],
            [1, 0, 0],
        );
        let faces = [
            (D::Down, down, [west, east, north, south]),
            (D::Up, up, [east, west, north, south]),
            (D::North, north, [up, down, east, west]),
            (D::South, south, [west, east, down, up]),
            (D::West, west, [up, down, north, south]),
            (D::East, east, [down, up, north, south]),
        ];
        let add = |a: [i32; 3], b: [i32; 3]| std::array::from_fn(|i| a[i] + b[i]);
        let index = |p: [i32; 3]| pi(p[0], p[1], p[2]);
        for x in [0, 1, 14, 15] {
            for y in [0, 1, 14, 15] {
                for z in [0, 1, 14, 15] {
                    let pos = [x, y, z];
                    for (face, normal, corners) in faces {
                        let samples = &SAMPLES[face as usize];
                        let cell = index(pos) as isize;
                        assert_eq!((cell + samples.step) as usize, index(add(pos, normal)));
                        for cubic in [false, true] {
                            let base_pos = if cubic { add(pos, normal) } else { pos };
                            let base = if cubic { cell + samples.step } else { cell };
                            for (i, corner) in corners.into_iter().enumerate() {
                                let p = add(base_pos, corner);
                                assert_eq!((base + samples.corners[i]) as usize, index(p));
                                assert_eq!((base + samples.out[i]) as usize, index(add(p, normal)));
                            }
                            for (a, b) in [(0, 2), (0, 3), (1, 2), (1, 3)] {
                                assert_eq!(
                                    (base + samples.diagonal[a][b]) as usize,
                                    index(add(add(base_pos, corners[a]), corners[b]))
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    const fn packed(block: u32, sky: u32) -> u32 {
        block << 4 | sky << 20
    }
    /// `LightCoordsUtil.smoothBlend` sample by sample, as vanilla writes it.
    fn vanilla_smooth_blend(mut a: u32, mut b: u32, mut c: u32, center: u32) -> u32 {
        if center >> 20 & 15 > 2 || center >> 4 & 15 > 2 {
            for n in [&mut a, &mut b, &mut c] {
                if *n == 0 {
                    *n = center;
                } else if *n >> 20 & 15 == 0 {
                    *n |= center & 0x00FF_0000;
                }
            }
        }
        (a + b + c + center) >> 2 & 0x00FF_00FF
    }
    fn smooth_blend(a: u32, b: u32, c: u32, center: u32) -> u32 {
        let [a, b, c, ..] = lift_dark([a, b, c, 0, 0, 0, 0, 0], center);
        blend(a, b, c, center)
    }
    #[test]
    fn smooth_blend_matches_vanilla_for_every_sample_and_centre() {
        // Block levels above 15 come from emissions outside the compact table.
        const BLOCK: [u32; 20] = [
            0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 19, 100, 255,
        ];
        let levels = |i: u32| packed(BLOCK[(i / 16 % 20) as usize], i % 16);
        for center in (0..320).map(levels) {
            for i in 0..320 {
                // Every sample in each place, beside two others that vary with it.
                let (n, m, o) = (levels(i), levels(i * 37 + 11), levels(i * 91 + 5));
                for [a, b, c] in [[n, m, o], [o, n, m], [m, o, n], [n, 0, n]] {
                    assert_eq!(
                        smooth_blend(a, b, c, center),
                        vanilla_smooth_blend(a, b, c, center),
                        "{a:#x} {b:#x} {c:#x} centre {center:#x}"
                    );
                }
            }
        }
    }
    #[test]
    fn tinted_matches_a_division_per_channel() {
        for gray in 0..256 {
            for value in 0..256 {
                // A different value in each channel, so a carry between lanes shows.
                let [r, g, b] = [value, 255 - value, (value * 7 + 3) & 255];
                let channel = |c: u32| gray * c / 255;
                assert_eq!(
                    tinted(gray, r << 16 | g << 8 | b),
                    0xFF00_0000 | channel(b) << 16 | channel(g) << 8 | channel(r),
                    "gray {gray} tint {r} {g} {b}"
                );
            }
            assert_eq!(tinted(gray, 0xFF_FFFF), 0xFF00_0000 | (gray * 0x01_0101));
            // The bits above the tint's channels are ignored.
            assert_eq!(tinted(gray, 0xFF12_3456), tinted(gray, 0x12_3456));
        }
    }
    #[test]
    fn shade_levels_match_the_float_arithmetic() {
        let samples = [
            AoInfo::from_info(&test_info(3, 1.0, true, false, true)).unwrap(),
            AoInfo::from_info(&test_info(15, 0.2, true, true, false)).unwrap(),
        ];
        for nether in [false, true] {
            for face in [D::Down, D::Up, D::North, D::South, D::West, D::East] {
                for (shaded, pack, by) in [
                    (true, false, cardinal(nether, face)),
                    (true, true, pack_flat(nether)),
                    (false, false, 1.0),
                    (false, true, 1.0),
                ] {
                    let shade = Shade::of(nether, face, shaded, pack);
                    assert_eq!(shade.by.to_bits(), by.to_bits());
                    assert_eq!(shade.gray, gray(by));
                    for i in 0..16usize {
                        let four = [0, 1, 2, 3].map(|bit| samples[i >> bit & 1]);
                        let [a, b, c, d] = four.map(AoInfo::shade);
                        let mean = (a + b + c + d) * 0.25;
                        let corner = <&[AoInfo]>::corner(four);
                        assert_eq!(<&[AoInfo]>::brightness(corner).to_bits(), mean.to_bits());
                        assert_eq!(<&[AoInfo]>::gray(corner, shade), scale(gray(mean), by));
                    }
                }
            }
        }
    }
    #[test]
    fn smooth_blend_replaces_dark_samples_with_the_centre() {
        let center = packed(2, 15);
        // A zero sample takes the centre; a sky-less sample borrows its sky.
        let blended = smooth_blend(0, packed(8, 0), packed(4, 15), center);
        assert_eq!(blended & 0xFF, (32 + 128 + 64 + 32) / 4);
        assert_eq!(blended >> 16 & 0xFF, 240);
        // A dark centre leaves samples untouched.
        assert_eq!(
            smooth_blend(0, 0, packed(15, 15), packed(1, 1)) & 0xFF,
            (240 + 16) / 4
        );
    }
    #[test]
    fn weighted_blend_narrows_like_java_int_casts() {
        let c = [packed(15, 15); 4];
        assert_eq!(weighted_blend(c, [0.25; 4]), packed(15, 15));
        // Negative weights (geometry past the block) wrap through the 0xFF mask.
        assert_eq!(
            weighted_blend([packed(1, 0); 4], [-0.25; 4]) & 0xFF,
            (-16i32 as u32) & 0xFF
        );
    }
    #[test]
    fn gray_floors_like_f32_floor() {
        let mut values = vec![
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            -0.0,
            1.0,
            -1.0,
            1e10,
            -1e10,
        ];
        for bits in (0..u32::MAX).step_by(7919) {
            values.push(f32::from_bits(bits));
        }
        for i in -3000..3000 {
            values.push(i as f32 / 1024.0);
        }
        for v in values {
            assert_eq!(gray(v), (v * 255.0).floor() as i32, "{v:e}");
        }
    }
    #[test]
    fn colour_arithmetic_matches_argb_helpers() {
        assert_eq!(gray(1.0), 255);
        assert_eq!(gray(0.8), 204);
        assert_eq!(scale(255, 0.5), 127);
        assert_eq!(scale(gray(0.6), 0.8), 122);
        assert_eq!(cardinal(true, D::Down), 0.9);
        assert_eq!(cardinal(false, D::Down), 0.5);
    }
    #[test]
    fn emission_raises_both_channels_and_drops_fractions() {
        assert_eq!(with_min(0x0087_0013, [0; 2]), 0x0087_0013);
        assert_eq!(with_min(0x0087_0013, [3; 2]), packed(3, 8));
        assert_eq!(max_coords(packed(3, 9), packed(7, 2)), packed(7, 9));
    }
    #[test]
    fn block_and_sky_minimums_raise_their_own_channel() {
        assert_eq!(with_min(0x0087_0013, [15, 0]), packed(15, 8));
        assert_eq!(with_min(0x0087_0013, [0, 15]), packed(1, 15));
        assert_eq!(with_min(0x0087_0013, [15, 15]), packed(15, 15));
    }
    #[test]
    fn flat_light_reads_the_neighbour_a_face_looks_at() {
        let pos = [4, 64, -2];
        let full_top = [
            [0.0, 1.0, 0.0],
            [0.0, 1.0, 1.0],
            [1.0, 1.0, 1.0],
            [1.0, 1.0, 0.0],
        ];
        // A cull face samples its neighbour, whatever the quad's shape.
        let inset = full_top.map(|[x, _, z]| [x, 0.75, z]);
        assert_eq!(
            flat_position(pos, &inset, D::Up, Some(D::Up), false),
            [4, 65, -2]
        );
        // A flush quad without a cull face samples its neighbour too: a block
        // drawn at a cell that is now opaque (a moving block, #3002) still
        // takes the light around it.
        assert_eq!(
            flat_position(pos, &full_top, D::Up, None, false),
            [4, 65, -2]
        );
        let west = [
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
            [0.0, 1.0, 1.0],
            [0.0, 1.0, 0.0],
        ];
        assert_eq!(flat_position(pos, &west, D::West, None, false), [3, 64, -2]);
        // An inset quad (a piston head's arm) takes the block's own light.
        assert_eq!(flat_position(pos, &inset, D::Up, None, false), pos);
        assert_eq!(flat_position(pos, &inset, D::Up, None, true), [4, 65, -2]);
    }
    #[test]
    fn quad_shape_classifies_partial_and_cubic_faces() {
        let full_top = [
            [0.0, 1.0, 0.0],
            [0.0, 1.0, 1.0],
            [1.0, 1.0, 1.0],
            [1.0, 1.0, 0.0],
        ];
        let s = QuadShape::new(&full_top, D::Up);
        assert!(s.cubic(false) && !s.partial);
        let slab_top = full_top.map(|[x, _, z]| [x, 0.5, z]);
        let s = QuadShape::new(&slab_top, D::Up);
        assert!(!s.cubic(false) && !s.partial);
        assert!(s.cubic(true));
        let small = slab_top.map(|[x, y, z]| [x * 0.5, y, z]);
        let s = QuadShape::new(&small, D::Up);
        assert!(s.partial);
        assert_eq!(s.bounds[EAST as usize], 0.5);
        assert_eq!(s.bounds[FLIP_EAST as usize], 0.5);
    }

    #[test]
    fn flat_light_requires_a_plane_even_on_a_full_block() {
        let pos = [5, 6, 7];
        for (face, axis, edge, threshold, neighbour) in [
            (D::Down, 1, 0.0, 0.0001, [5, 5, 7]),
            (D::Up, 1, 1.0, 0.9999, [5, 7, 7]),
            (D::North, 2, 0.0, 0.0001, [5, 6, 6]),
            (D::South, 2, 1.0, 0.9999, [5, 6, 8]),
            (D::West, 0, 0.0, 0.0001, [4, 6, 7]),
            (D::East, 0, 1.0, 0.9999, [6, 6, 7]),
        ] {
            let plane = |depth| {
                [[0., 0.], [1., 0.], [1., 1.], [0., 1.]].map(|[a, b]| {
                    let mut p = [depth, a, b];
                    p.swap(0, axis);
                    p
                })
            };
            let flush = plane(edge);
            let inset = plane(threshold);
            let mut sloped = flush;
            sloped[0][axis] = 0.5;
            for full in [false, true] {
                let light = |quad| flat_position(pos, quad, face, None, full);
                assert_eq!(light(&flush), neighbour);
                assert_eq!(light(&inset), if full { neighbour } else { pos });
                assert_eq!(light(&sloped), pos);
            }
        }
    }

    fn test_info(emission: u8, shade: f32, permeable: bool, solid: bool, emissive: bool) -> Info {
        Info {
            solid,
            full: false,
            permeable,
            shade,
            emission,
            tier: 0,
            emissive,
            fluid: horizon_world::fluid::FluidState::EMPTY,
            model: false,
            block_entity: false,
            tints: [super::super::Tint::None; 2],
            tint_count: 0,
            colormap: None,
            offset: None,
            legacy_solid: false,
            overlay: false,
            leaves: false,
            pane: false,
            opaque_cube: false,
            blocks_flow: false,
            ice: false,
            opaque_ice: false,
            small_plant: false,
            roots: false,
            sturdy: 0,
            face: [0; 6],
            cover: [0.0; 6],
        }
    }

    #[test]
    fn ao_info_round_trips_every_valid_bit_combination() {
        assert_eq!(std::mem::size_of::<AoInfo>(), 1);
        let mut seen = [false; 256];
        for emission in 0..=15u8 {
            for shade in [0.2f32, 1.0f32] {
                for permeable in [false, true] {
                    for solid in [false, true] {
                        for emissive in [false, true] {
                            let info = test_info(emission, shade, permeable, solid, emissive);
                            let ao = AoInfo::from_info(&info).expect("representable");
                            assert!(!seen[ao.0 as usize], "duplicate AoInfo byte {}", ao.0);
                            seen[ao.0 as usize] = true;
                            assert_eq!(ao.emission(), emission);
                            assert_eq!(ao.shade().to_bits(), shade.to_bits());
                            assert_eq!(ao.permeable(), permeable);
                            assert_eq!(ao.solid(), solid);
                            assert_eq!(ao.emissive(), emissive);
                            for light in 0..=255u8 {
                                assert_eq!(
                                    ao.packed_coords(light),
                                    packed_coords(&info, light),
                                    "emission={emission} emissive={emissive} light={light:#x}"
                                );
                            }
                        }
                    }
                }
            }
        }
        assert!(seen.iter().all(|&s| s), "all 256 bit patterns covered");
    }

    #[test]
    fn ao_info_rejects_unrepresentable_shade_and_emission_for_fallback() {
        for shade in [
            0.0f32,
            -0.0,
            0.5,
            0.8,
            f32::from_bits(0.2f32.to_bits() + 1),
            f32::NAN,
            f32::INFINITY,
        ] {
            let info = test_info(0, shade, true, false, false);
            assert_eq!(AoInfo::from_info(&info), None, "shade={shade:?}");
            let table = AoInfo::build_table(&[test_info(0, 1.0, true, false, false), info]);
            assert!(table.is_empty(), "non-binary shade must trigger fallback");
        }
        for emission in [16u8, 17, 255] {
            let info = test_info(emission, 1.0, true, false, false);
            assert_eq!(AoInfo::from_info(&info), None, "emission={emission}");
            let table = AoInfo::build_table(&[test_info(0, 0.2, false, true, false), info]);
            assert!(table.is_empty(), "emission > 15 must trigger fallback");
        }
        let valid = [
            test_info(0, 1.0, true, false, false),
            test_info(15, 0.2, false, true, true),
        ];
        assert_eq!(AoInfo::build_table(&valid).len(), valid.len());
    }

    #[test]
    fn ambient_occlusion_compact_table_matches_full_info_bit_for_bit() {
        let mut infos = Vec::new();
        for emission in [0u8, 1, 7, 15] {
            for shade in [0.2f32, 1.0f32] {
                for permeable in [false, true] {
                    for solid in [false, true] {
                        for emissive in [false, true] {
                            infos.push(test_info(emission, shade, permeable, solid, emissive));
                        }
                    }
                }
            }
        }
        let ao_table = AoInfo::build_table(&infos);
        assert_eq!(ao_table.len(), infos.len());

        let mut rng = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };
        let cells = super::super::P.pow(3);
        let pad = Padded {
            blocks: (0..cells)
                .map(|_| (next() as usize % infos.len()) as u32)
                .collect(),
            light: (0..cells)
                .map(|i| match i % 11 {
                    0 => 0x00,
                    1 => 0xF0,
                    2 => 0x0F,
                    3 => 0xFF,
                    _ => next() as u8,
                })
                .collect(),
        };

        let face_quads = [
            (
                D::Down,
                [
                    [0.0, 0.0, 0.0],
                    [0.0, 0.0, 1.0],
                    [1.0, 0.0, 1.0],
                    [1.0, 0.0, 0.0],
                ],
                [
                    [0.2, 0.5, 0.1],
                    [0.2, 0.5, 0.8],
                    [0.7, 0.5, 0.8],
                    [0.7, 0.5, 0.1],
                ],
            ),
            (
                D::Up,
                [
                    [0.0, 1.0, 0.0],
                    [0.0, 1.0, 1.0],
                    [1.0, 1.0, 1.0],
                    [1.0, 1.0, 0.0],
                ],
                [
                    [0.1, 0.5, 0.2],
                    [0.1, 0.5, 0.9],
                    [0.8, 0.5, 0.9],
                    [0.8, 0.5, 0.2],
                ],
            ),
            (
                D::North,
                [
                    [0.0, 0.0, 0.0],
                    [0.0, 1.0, 0.0],
                    [1.0, 1.0, 0.0],
                    [1.0, 0.0, 0.0],
                ],
                [
                    [0.2, 0.2, 0.4],
                    [0.2, 0.9, 0.4],
                    [0.7, 0.9, 0.4],
                    [0.7, 0.2, 0.4],
                ],
            ),
            (
                D::South,
                [
                    [0.0, 0.0, 1.0],
                    [0.0, 1.0, 1.0],
                    [1.0, 1.0, 1.0],
                    [1.0, 0.0, 1.0],
                ],
                [
                    [0.1, 0.1, 0.6],
                    [0.1, 0.8, 0.6],
                    [0.8, 0.8, 0.6],
                    [0.8, 0.1, 0.6],
                ],
            ),
            (
                D::West,
                [
                    [0.0, 0.0, 0.0],
                    [0.0, 0.0, 1.0],
                    [0.0, 1.0, 1.0],
                    [0.0, 1.0, 0.0],
                ],
                [
                    [0.3, 0.1, 0.2],
                    [0.3, 0.1, 0.9],
                    [0.3, 0.7, 0.9],
                    [0.3, 0.7, 0.2],
                ],
            ),
            (
                D::East,
                [
                    [1.0, 0.0, 0.0],
                    [1.0, 0.0, 1.0],
                    [1.0, 1.0, 1.0],
                    [1.0, 1.0, 0.0],
                ],
                [
                    [0.7, 0.2, 0.1],
                    [0.7, 0.2, 0.8],
                    [0.7, 0.8, 0.8],
                    [0.7, 0.8, 0.1],
                ],
            ),
        ];

        for pos in [[0, 0, 0], [7, 8, 9], [15, 15, 15], [0, 15, 7]] {
            let own_id = pad.blocks[pi(pos[0], pos[1], pos[2])] as usize;
            for (face, full_quad, partial_quad) in face_quads {
                for quad in [full_quad, partial_quad] {
                    let quad_shape = QuadShape::new(&quad, face);
                    for full in [false, true] {
                        infos[own_id].full = full;
                        let shade = Shade::of(false, face, true, false);
                        let fast = ambient_occlusion(
                            &pad,
                            &ao_table,
                            ao_table[own_id],
                            pos,
                            &quad_shape,
                            face,
                            full,
                            shade,
                        );
                        let slow = ambient_occlusion_full(
                            &pad,
                            &InfoTable::from(infos.clone()),
                            &infos[own_id],
                            pos,
                            &quad_shape,
                            face,
                            shade,
                        );
                        assert_eq!(
                            fast.brightness.map(f32::to_bits),
                            slow.brightness.map(f32::to_bits),
                            "brightness mismatch at {pos:?} {face:?} full={full}"
                        );
                        assert_eq!(
                            fast.gray, slow.gray,
                            "grey level mismatch at {pos:?} {face:?} full={full}"
                        );
                        assert_eq!(
                            slow.gray,
                            slow.brightness.map(|b| scale(gray(b), shade.by)),
                            "grey level at {pos:?} {face:?} full={full}"
                        );
                        assert_eq!(
                            fast.coords, slow.coords,
                            "light mismatch at {pos:?} {face:?} full={full}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn ambient_occlusion_full_handles_non_binary_shade_values() {
        let infos = [
            test_info(0, 1.0, true, false, false),
            test_info(0, 0.5, false, true, false),
        ];
        assert!(AoInfo::build_table(&infos).is_empty());
        let cells = super::super::P.pow(3);
        let mut pad = Padded {
            blocks: vec![0; cells],
            light: vec![0xF0; cells],
        };
        // Place the custom-shade neighbour at one corner above the top face at (4, 4, 4):
        // Up face has base (4, 5, 4); East corner is (5, 5, 4).
        pad.blocks[pi(5, 5, 4)] = 1;
        let full_top = [
            [0.0, 1.0, 0.0],
            [0.0, 1.0, 1.0],
            [1.0, 1.0, 1.0],
            [1.0, 1.0, 0.0],
        ];
        let quad_shape = QuadShape::new(&full_top, D::Up);
        let brightness = ambient_occlusion_full(
            &pad,
            &InfoTable::from(infos.to_vec()),
            &infos[0],
            [4, 4, 4],
            &quad_shape,
            D::Up,
            Shade::of(false, D::Up, true, false),
        )
        .brightness;
        // The two East vertices average (1.0 + 0.5 + 1.0 + 1.0) * 0.25 = 0.875;
        // the two West vertices stay 1.0.
        assert_eq!(brightness, [1.0, 1.0, 0.875, 0.875]);
    }
}

//! GPU culling: the frame's near solid sections culled and their draws listed
//! by a compute pass, and drawn with one `multi_draw_indexed_indirect_count`
//! per arena page, where the device can draw a count the GPU wrote
//! (`MULTI_DRAW_INDIRECT_COUNT`: DX12, Vulkan 1.2 or
//! `VK_KHR_draw_indirect_count`). Walking those sections on the CPU, listing a
//! few draws per section by the sides it shows the eye and grouping them by
//! page costs the render thread time in proportion to the sections in view.
//!
//! Every resident section with solid quads has a record here, under an id it
//! keeps for as long as it stays (`SectionGpu::gpu_id`; resident slots move on
//! every removal). The pass keeps the sections whose column is within the
//! render distance (`streaming::in_view_distance`), that cave culling's graph
//! reaches and whose box is in the frustum, and draws the runs of each one's
//! solid quads that can face the eye (gfx.rs `facing_runs`), with the origin
//! the walk would give it: `resident::origin`'s f32 bits, copied, never
//! computed on the GPU. Within the render distance the CPU's walk then lists
//! only the sections whose translucent quads it draws, that have no record, or
//! that fade (`Resident::walk`); past it, it lists every section as before. A
//! section whose instance carries a fade, fading in or out, has its record
//! flagged (`FADING`, gfx.rs `mark_fades`) until it is whole: the pass leaves
//! it out, and the CPU draws it with its fade.
//!
//! The graph is the one the walk reads that frame (`occlusion::Reach`). Its
//! search keeps the cells it reached as bits too, and `Occlusion` a generation
//! that changes whenever an answer of its `contains` may: the pass keeps a copy
//! of the bits, sent through the staging belt when the generation moves, and
//! the shader's `reached` answers as `contains` does, the sky band above a
//! clamped box included.
//!
//! The integer frustum test (`tables`, `rounded_box`) keeps every section the
//! walk's would and a thin shell more, alike on every backend; a frame whose
//! sums could leave i32 is drawn by the CPU (`Prepared::Cpu`).
//!
//! Its statistics, the sections the pass kept and their draws (`counts[0]`,
//! `counts[1]`), are copied after the pass into one of `READBACKS` small
//! buffers with the CPU's part of the same frame (`copy_stats`), mapped once the
//! frame is submitted (`submitted`, from the frame's after-submit hook) and
//! taken in a frame or a few later (`collect`); nothing waits for them.
//!
//! A record also holds where its section's buckets of solid quads by the side
//! they face end, and what `mesher::Sides::visible_from` compares the eye with
//! for each, its margin in (`Sides::thresholds`); the tables hold the eye less
//! each origin, the CPU's own f32 difference. Both are keys that order as their
//! floats do (`order_key`), so the shader only compares integers and finds the
//! CPU's runs on every backend, a GPU that flushes subnormal floats too. The
//! buckets that can face the eye lie in at most `RUNS` runs: a draw each.
//!
//! The pass `apply`s the records that changed, then `cull` keeps the sections
//! in view, writes their runs and counts their draws per page, distance band
//! (`BANDS`) and block of ids, `scan` turns the counts into where each block's
//! draws start (band 0 through `BANDS - 1` front-to-back within each page), and
//! `scatter` writes every block's draws there, ordered per page and phase by
//! distance band, section id, and each section's runs. Appended with atomics
//! alone, a page's draws would come in the order the GPU happens to schedule
//! them, and where faces of two sections meet at exactly the same depth the
//! later draw keeps the pixel, so such pixels would flicker; band-then-id order
//! stays deterministic for a camera column while giving early-Z coarse
//! front-to-back order.
//!
//! This is not `cull` (occlusion culling, `HORIZON_GPU_CULL`), which tests the
//! CPU's lists against phase 1's depth: frames drawn from here leave it off.
//!
//! wgpu checks a count draw only against the size of its buffers, never draw by
//! draw, so every draw here is in bounds by construction: it draws a run of its
//! section's own solid quads (a record's buckets end within them), so its index
//! count is at most theirs times 6, which the quad index buffer covers (it grows
//! before a larger mesh uploads), and its base vertex lies in its section's own
//! range of the page it is drawn from; its first instance is an id below the
//! table's end, which `origins` holds; and each page's count is clamped to its
//! region, which `scatter` never writes past. A region has room for `RUNS` draws
//! of every record of its page, the most a section has, so nothing is clamped.
use super::{
    Frustum, SectionKey,
    arena::{Arena, try_create},
    occlusion::Reach,
    pack_timing::{PassTiming, compute_parts},
    resident,
    submit::Queue,
    upload::Uploads,
};
use crate::{graphics::GpuCullingOffer, mesher::Sides};
use glam::{DVec3, DVec4, Mat4, Vec3};
use std::{
    cmp::Reverse,
    collections::BinaryHeap,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
    time::Instant,
};

/// One section (`gpu_culling.wgsl`'s `Section`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct Record {
    /// Section x, y (from the level's bottom), z and arena page; -1: a free id.
    key: [i32; 4],
    /// The first vertex of its solid quads (a draw's base vertex, an i32: a
    /// page holds fewer vertices), its solid quads (where its last bucket by
    /// facing side ends), its box (`rounded_box`), then its flags (`FADING`).
    a: [u32; 4],
    /// Where its first six buckets end, in `mesher::Sides` order: +X, +Z, the
    /// other bucket, +Y, -Z, -X (`facing`).
    ends: [u32; 6],
    /// What its buckets facing +X, +Z, +Y, -Z, -X and -Y compare the eye's
    /// keys with (`facing`).
    keys: [u32; 6],
}

/// In `Record::a[3]`: the CPU draws the section's solid quads while it fades
/// (gfx.rs `SectionGpu::gpu_fading`), and the pass leaves it out.
const FADING: u32 = 1;

impl Record {
    const FREE: Self = Self {
        key: [0, 0, 0, -1],
        a: [0; 4],
        ends: [0; 6],
        keys: [0; 6],
    };
    const BYTES: u64 = std::mem::size_of::<Self>() as u64;
    /// `quads` solid quads from vertex `start` of arena page `page`, within the
    /// box `boxed` (`rounded_box`), all in the other bucket, drawn from
    /// everywhere, as a mesh that was not sorted (`Sides::unsorted`).
    pub fn new(key: SectionKey, page: u32, start: u64, quads: u32, boxed: u32) -> Self {
        Self {
            key: [key.0, key.1, key.2, page as i32],
            a: [start as u32, quads, boxed, 0],
            ends: [0, 0, quads, quads, quads, quads],
            keys: [0; 6],
        }
    }
    /// The record, its solid quads in `sides`' buckets by the side they face,
    /// so that the pass draws the runs of them that can face the eye as the CPU
    /// does (gfx.rs `facing_runs`). A mesh sorted for two passes (Metal's,
    /// which GPU culling never runs on) stays drawn whole.
    pub fn facing(mut self, sides: &Sides) -> Self {
        let Some((ends, t)) = sides.thresholds() else {
            return self;
        };
        let quads = self.a[1];
        debug_assert_eq!(ends[6], quads, "its buckets hold its solid quads");
        // Within its solid quads whatever its buckets say, so its runs are too.
        self.ends = std::array::from_fn(|b| ends[b].min(quads));
        self.keys = [0, 1, 3, 4, 5, 6].map(|b| threshold_key(t[b], b < 4));
        self
    }
    /// The record, `FADING` when `on`.
    pub fn fading(mut self, on: bool) -> Self {
        if on {
            self.a[3] |= FADING;
        }
        self
    }
    fn page(&self) -> Option<u32> {
        u32::try_from(self.key[3]).ok()
    }
    fn is_fading(&self) -> bool {
        (self.a[3] & FADING) != 0
    }
}

/// `x` as a u32 that orders as `x` does among the floats that are not NaN, -0
/// as 0: `a < b` exactly when `order_key(a) < order_key(b)`. The shader
/// compares these where the CPU compares the floats, so no flush of subnormal
/// floats (FXC's, a Vulkan driver's) changes an answer.
fn order_key(x: f32) -> u32 {
    let bits = if x == 0.0 { 0 } else { x.to_bits() };
    // Below 0, larger bits are smaller floats.
    if bits < 0x8000_0000 {
        bits | 0x8000_0000
    } else {
        !bits
    }
}

/// A bucket's threshold as a key (`Record::facing`). A NaN, which
/// `Sides::visible_from` finds no eye past, gets a key no eye's passes: above
/// +∞'s for a bucket facing a positive direction, which an eye must exceed,
/// below -∞'s for one facing a negative direction. `sort` makes none: a quad
/// joins a side only when its four corners are equal along its axis, which
/// NaN never is.
fn threshold_key(t: f32, positive: bool) -> u32 {
    match (t.is_nan(), positive) {
        (false, _) => order_key(t),
        (true, true) => u32::MAX,
        (true, false) => 0,
    }
}

/// The most draws a section has: the runs its buckets that can face the eye
/// lie in. Two runs are apart by a bucket left out, so 7 buckets hold at most 4.
const RUNS: u32 = 4;
/// Words per id in `runs` (the shader's `RUN_WORDS`): its page, flags and draws,
/// then each draw's first quad and quads, then its two occlusion stamps.
const RUN_WORDS: u64 = 1 + 2 * RUNS as u64 + 2;

/// `rounded_box` for bounds past what a box's codes hold, or not finite: no
/// frustum plane rejects it, so it is drawn wherever its column is within the
/// render distance.
const UNBOUNDED: u32 = 1 << 31;
/// What a box's ends, -8 to 23 blocks from its section's origin, add to make
/// their 5-bit codes.
const CODE_OFFSET: i32 = 8;

/// A record's box: its section's quad bounds (`SectionMesh::bounds`; `None` is
/// the whole cell) rounded out to whole blocks, each low end at most 16 and
/// each high end at least 0, so that along every axis the box reaches its cell.
/// A column the walk finds entirely inside the frustum then holds no box the
/// frustum test rejects, whatever its bounds. Packed as 5-bit codes: the low
/// ends along x, y and z in bits 0 to 14, the high ends in bits 15 to 29.
/// `UNBOUNDED` where an end is past -8 to 23 (never clamped inward) or the
/// bounds are not finite.
pub(super) fn rounded_box(bounds: Option<[Vec3; 2]>) -> u32 {
    let [min, max] = bounds.unwrap_or([Vec3::ZERO, Vec3::splat(16.0)]);
    let mut packed = 0;
    for axis in 0..3 {
        // `as` takes NaN to 0: tested first.
        if !(min[axis].is_finite() && max[axis].is_finite()) {
            return UNBOUNDED;
        }
        let low = (min[axis].floor() as i32).min(16);
        let high = (max[axis].ceil() as i32).max(0);
        if low < -CODE_OFFSET || high > 31 - CODE_OFFSET {
            return UNBOUNDED;
        }
        packed |= (((low + CODE_OFFSET) as u32) << (5 * axis))
            | (((high + CODE_OFFSET) as u32) << (15 + 5 * axis));
    }
    packed
}

/// A changed record, for `apply` (`gpu_culling.wgsl`'s `Update`).
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Update {
    /// Its id, and padding to the record's alignment.
    id: [u32; 4],
    record: Record,
}

impl Update {
    const BYTES: u64 = std::mem::size_of::<Self>() as u64;
}

/// `gpu_culling.wgsl`'s `Params`.
#[repr(C)]
#[derive(Clone, Copy, Default, bytemuck::Pod, bytemuck::Zeroable)]
struct Params {
    /// Ids the pass tests, and the `Update`s `apply` writes.
    ids: u32,
    updates: u32,
    /// Arena pages the counts and regions cover (at least one), and where the
    /// regions start in `tables`, in words.
    pages: u32,
    regions: u32,
    /// Bits 3j, 3j + 1 and 3j + 2: frustum plane j's x, y and z are at least 0.
    signs: u32,
    /// The render distance in columns, and the camera's column.
    near: i32,
    cam_x: i32,
    cam_z: i32,
    /// The tables' first column: x, 0, z, 0.
    first: [i32; 4],
    /// Their entries along x, y and z, and 0.
    cells: [u32; 4],
    /// Each frustum plane's w term, its margin in (`tables`), then 0, 0.
    w: [[i32; 4]; 2],
    /// Cave culling's graph (`Reach`): from x, from z, radius, lowest section y.
    reach: [i32; 4],
    /// Its height in sections, and the level's (the sky band's top section).
    reach_height: i32,
    reach_sections: i32,
    /// `REACH`, `SKY`, `EYE`, `OCCLUDE`, `PROBE`.
    flags: u32,
    /// With `EYE`, where the eye's keys start in `tables`, in words.
    eyes: u32,
    /// With `OCCLUDE`: the frame's stamp (never 0), where the boxes to test
    /// start in `counts`, in words, 0, 0.
    occl: [u32; 4],
    /// The world pass's view projection, which the test draws its boxes with.
    view_proj: [[f32; 4]; 4],
}

/// Counts before the pages' (the shader's `STATS`): the sections `cull` kept,
/// the draws (fewer only where a region was short), then occlusion's: the
/// quads of the sections with runs and of the tested boxes not seen (the
/// gate's share), the box draw (its instances: the boxes tested), and the
/// boxes not seen.
const STATS: u64 = 12;
const QUADS: usize = 2;
const HIDDEN_QUADS: usize = 3;
const BOX: u64 = 4;
const HIDDEN: usize = 9;
/// Statistics on their way back at once, a frame or a few late so the CPU never
/// waits (as `cull`'s results).
const READBACKS: usize = 3;
const FREE: u8 = 0;
const PENDING: u8 = 1;
const MAPPED: u8 = 2;
/// Its mapping failed or the device lost its buffer: never copied into or
/// unmapped again, so the statistics stop (as `timing::GpuTimer`'s).
const FAILED: u8 = 3;
/// In `Params::flags` (the shader's `REACH`): cave culling's graph is in
/// `reach`.
const REACH: u32 = 1;
/// In `Params::flags` (the shader's `SKY`): its search reached the box's top
/// layer, so the sky band above a clamped box is reached.
const SKY: u32 = 2;
/// In `Params::flags` (the shader's `EYE`): solid quads facing away from the
/// eye are left out, its keys in `tables` from `Params::eyes`.
const EYE: u32 = 4;
/// In `Params::flags` (the shader's `OCCLUDE` and `PROBE`): the frame occludes,
/// and it tests every box (cull.rs's probe frame).
const OCCLUDE: u32 = 8;
const PROBE: u32 = 16;
/// Ids per block (the shader's `BLOCK`), and the workgroup of the passes over ids.
const WORKGROUP: u32 = 64;
/// Front-to-back distance bands per page (the shader's `BANDS`: 0..4, 4..8,
/// 8..16, and >=16 chunks from the camera).
const BANDS: u64 = 4;
/// Workgroups along x when there are more (the shader's `ROW`).
const ROW: u32 = 65535;
/// Changed records past which the whole table is written at once: their
/// updates would pass a megabyte, the staging belt's chunk (`upload::Uploads`).
const DIRTY_LIMIT: usize = (1 << 20) / Update::BYTES as usize;
/// The frustum test's unit: its terms are 256ths of a block.
const SCALE: f64 = 256.0;
/// f32's unit roundoff: one rounding of the walk's f32 frustum test is off by
/// at most this share of its result.
const UNIT: f64 = f32::EPSILON as f64 / 2.0;
/// The most a plane's terms may sum to in magnitude: below it no partial sum of
/// them, in any order, leaves i32.
const HEADROOM: f64 = (1 << 30) as f64;

/// Tests read the counts, draws and origins back.
const TEST_READ: wgpu::BufferUsages = if cfg!(test) {
    wgpu::BufferUsages::COPY_SRC
} else {
    wgpu::BufferUsages::empty()
};

/// What a frame's pass works from.
#[derive(Clone, Copy)]
pub(super) struct FrameInputs<'a> {
    pub(super) camera: DVec3,
    /// The level's lowest block y and its height in sections.
    pub(super) min_y: i32,
    pub(super) sections: i32,
    /// The render distance in columns, as the walk takes it.
    pub(super) radius: i32,
    /// The frustum the walk culls with (a GPU frame has no water mirror).
    pub(super) frustum: &'a Frustum,
    /// The cave-culling graph, while cave culling runs and has one
    /// (`Occlusion::reach`); `None`: every section counts as reached.
    pub(super) reach: Option<Reach<'a>>,
    /// The eye (`view::projection_center`), while solid quads facing away
    /// from it are left out (`sides_on`); `None`: every solid quad is drawn. A
    /// GPU frame has no water mirror, whose eye below would see more of them.
    pub(super) eye: Option<Vec3>,
    /// The world pass's view projection (gfx.rs `globals.view_proj`), and
    /// whether occlusion culling is on: frames that can run its test then
    /// do, by its gate (`GpuCulling::occluding`).
    pub(super) view_proj: Mat4,
    pub(super) occlude: bool,
}

impl<'a> FrameInputs<'a> {
    pub(super) fn new(
        camera: DVec3,
        min_y: i32,
        sections: i32,
        radius: i32,
        frustum: &'a Frustum,
    ) -> Self {
        Self {
            camera,
            min_y,
            sections,
            radius,
            frustum,
            reach: None,
            eye: None,
            view_proj: Mat4::IDENTITY,
            occlude: false,
        }
    }

    pub(super) fn with_reach(mut self, reach: Option<Reach<'a>>) -> Self {
        self.reach = reach;
        self
    }

    pub(super) fn with_eye(mut self, eye: Option<Vec3>) -> Self {
        self.eye = eye;
        self
    }

    pub(super) fn with_view_proj(mut self, view_proj: Mat4) -> Self {
        self.view_proj = view_proj;
        self
    }

    pub(super) fn with_occlude(mut self, occlude: bool) -> Self {
        self.occlude = occlude;
        self
    }

    #[cfg(test)]
    pub(super) fn with_camera(mut self, camera: DVec3) -> Self {
        self.camera = camera;
        self
    }
}

/// What `GpuCulling::prepare` made of a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Prepared {
    /// The pass is ready: `dispatch` it, and `draw`.
    Gpu,
    /// The frame's frustum planes would leave the test's integers (`HEADROOM`),
    /// its camera is not finite, or its eye less an origin is not a number:
    /// the CPU draws it, and the records that changed are written by the next
    /// frame the GPU draws.
    Cpu,
    /// A buffer failed to grow.
    OutOfMemory,
}

/// A part of a compute pass: `pipeline` over `[x, y]` workgroups, nothing when `x` is 0.
fn step<'a>(
    group: &'a wgpu::BindGroup,
    pipeline: &'a wgpu::ComputePipeline,
    [x, y]: [u32; 2],
) -> impl FnMut(&mut wgpu::ComputePass<'_>) + 'a {
    move |pass| {
        if x > 0 {
            pass.set_bind_group(0, group, &[]);
            pass.set_pipeline(pipeline);
            pass.dispatch_workgroups(x, y, 1);
        }
    }
}

/// The frame's `tables` before the regions, into `words`, and the parameters
/// the frustum test and facing read with them; `None` when the CPU draws the
/// frame (`Prepared::Cpu`): a sum of a plane's terms could leave i32
/// (`HEADROOM`), the camera is not finite, or the eye less an origin is NaN,
/// which no key orders.
///
/// The words: the origins' f32 bits along x (the columns within the render
/// distance), y (the level's sections) and z, the walk's own
/// `resident::origin(..).as_vec3()`; per plane, its terms for those origins
/// along x, y and z; per plane and axis, its terms for the 32 box codes; with
/// an eye, its keys (`Params::eyes`): the eye less each origin, the f32
/// difference `facing_runs_from` takes along that axis, as an `order_key`. A term
/// is the plane's component times an origin or a box's end, in 256ths of a
/// block, rounded up: the product of two f32 values is exact in f64, so a
/// plane's terms for a section sum to at least 256 times its exact value at the
/// corner of the box `Frustum::intersects` looks at. Its w carries a margin over
/// what the walk's f32 test can round away, at most 6u |p| V + 2u |w| (u is
/// `UNIT`, V the largest corner along each axis): the corner `fl(o + b)`, the
/// products and sums of `intersects`, and the column top `fl(o + 16)` of
/// `contains`, each off by at most u of its size. So the GPU keeps every box the
/// walk keeps, and every box of a column the walk finds entirely inside the
/// frustum, as each box reaches its cell (`rounded_box`). A plane that is not
/// finite rejects nothing, as in `intersects`: its terms are 0, its w 1.
fn tables(input: &FrameInputs<'_>, words: &mut Vec<u32>) -> Option<Params> {
    words.clear();
    // Before the origins: an infinite camera's column would take
    // `resident::origin` past i32.
    if !input.camera.is_finite() {
        return None;
    }
    let radius = input.radius.max(0);
    let side = 2 * radius + 1;
    let height = input.sections.max(0);
    let (cx, cz) = resident::camera_column(input.camera);
    let (x0, z0) = (cx - radius, cz - radius);
    let origin = |key| resident::origin(key, input.min_y, input.camera).as_vec3();
    words.extend((x0..x0 + side).map(|x| origin((x, 0, 0)).x.to_bits()));
    words.extend((0..height).map(|y| origin((0, y, 0)).y.to_bits()));
    words.extend((z0..z0 + side).map(|z| origin((0, 0, z)).z.to_bits()));
    let (nx, ny) = (side as usize, height as usize);
    let axes = [0..nx, nx..nx + ny, nx + ny..words.len()];
    // Along each axis, the largest origin plus 24: more than any corner of a box
    // (its ends reach 23) or of a column's box.
    let reach = axes.clone().map(|axis| {
        let sizes = words[axis]
            .iter()
            .map(|&o| f64::from(f32::from_bits(o)).abs());
        sizes.fold(0.0, f64::max) + 24.0
    });
    let planes = input.frustum.planes().map(|p| {
        if p.is_finite() {
            p.as_dvec4()
        } else {
            DVec4::ZERO
        }
    });
    // Each plane's largest terms in magnitude, along each axis, which bound its
    // sums.
    let mut largest = [0.0; 6];
    for (j, p) in planes.iter().enumerate() {
        for (axis, origins) in axes.iter().enumerate() {
            let mut most: f64 = 0.0;
            for i in origins.clone() {
                let term = (SCALE * (p[axis] * f64::from(f32::from_bits(words[i])))).ceil();
                most = most.max(term.abs());
                words.push(term as i32 as u32);
            }
            largest[j] += most;
        }
    }
    let mut signs: u32 = 0;
    for (j, p) in planes.iter().enumerate() {
        for axis in 0..3 {
            // `intersects` looks at a box's high end where the plane's component
            // is at least 0 (alike in f64).
            signs |= u32::from(p[axis] >= 0.0) << (3 * j + axis);
            let mut most: f64 = 0.0;
            for code in 0..32 {
                let term = (SCALE * p[axis] * f64::from(code - CODE_OFFSET)).ceil();
                most = most.max(term.abs());
                words.push(term as i32 as u32);
            }
            largest[j] += most;
        }
    }
    // The eye's keys, its own f32 difference with each origin as the CPU takes
    // it for every section it draws (`facing_runs_from`).
    let (mut eyes, mut nan) = (0, false);
    if let Some(eye) = input.eye {
        eyes = words.len() as u32;
        for (axis, origins) in axes.iter().enumerate() {
            for i in origins.clone() {
                let d = eye[axis] - f32::from_bits(words[i]);
                nan |= d.is_nan();
                words.push(order_key(d));
            }
        }
    }
    let w = planes.map(|p| {
        let rounding: f64 = (0..3).map(|axis| p[axis].abs() * reach[axis]).sum();
        let margin = (SCALE * (6.0 * UNIT * rounding + 2.0 * UNIT * p.w.abs())).ceil() + 1.0;
        (SCALE * p.w).ceil() + margin
    });
    let fits = (0..6).all(|j| largest[j] + w[j].abs() <= HEADROOM);
    if !fits || nan {
        return None;
    }
    let w = w.map(|w| w as i32);
    Some(Params {
        signs,
        near: radius,
        cam_x: cx,
        cam_z: cz,
        first: [x0, 0, z0, 0],
        cells: [side as u32, height as u32, side as u32, 0],
        w: [[w[0], w[1], w[2], w[3]], [w[4], w[5], 0, 0]],
        flags: if input.eye.is_some() { EYE } else { 0 },
        eyes,
        ..Default::default()
    })
}

/// Whether GPU culling is offered: where the device draws a count the GPU wrote
/// and runs compute shaders, where its multi-draws offset instance-rate origins
/// by each draw's first instance (`multi_draw`; Intel Gen11/Gen12's Vulkan
/// driver gets that wrong, `flat::is_broken_intel_vulkan`, tested here too for
/// when flat draws are off), outside OpenGL (its native lists still need a
/// CPU-supplied count), and where vanilla frames never draw flat (flat
/// draws off, or for a shader pack's terrain alone): flat draws copy the CPU's
/// lists.
pub(super) fn supported(
    info: &wgpu::AdapterInfo,
    features: wgpu::Features,
    downlevel: wgpu::DownlevelFlags,
    limits: &wgpu::Limits,
    multi_draw: bool,
    flat_min_sections: Option<usize>,
) -> bool {
    multi_draw
        && info.backend != wgpu::Backend::Gl
        && flat_min_sections.is_none_or(|min| min == usize::MAX)
        && features.contains(wgpu::Features::MULTI_DRAW_INDIRECT_COUNT)
        && downlevel.contains(wgpu::DownlevelFlags::COMPUTE_SHADERS)
        // The pass binds 8, the last cave culling's graph.
        && limits.max_storage_buffers_per_shader_stage >= 8
        && !super::flat::is_broken_intel_vulkan(info)
        && !loses_base_vertex(info, flat_min_sections.is_some())
}

/// DX12's count draws leave each draw's base vertex out of `vertex_index`, by which the
/// pulled solid pipelines (those of a device with flat page groups) read the page.
/// shortcut: not offered there, until GPU culling's draws carry their base vertex otherwise.
pub(super) fn loses_base_vertex(info: &wgpu::AdapterInfo, flat_page_groups: bool) -> bool {
    info.backend == wgpu::Backend::Dx12 && flat_page_groups
}

/// DX12's count draws also leave the quads' looks out of reach: a pack's terrain finds its quad's
/// look by `vertex_index` (`looks`), so with looks on, the frame draws the CPU's lists, whose
/// draws carry their base vertex.
pub(super) fn looks_lose_base_vertex(info: &wgpu::AdapterInfo, looks: bool) -> bool {
    looks && info.backend == wgpu::Backend::Dx12
}

/// What the settings offer (`graphics::GpuCullingOffer`): where `supported`
/// holds, but not on a software adapter (WARP, lavapipe), whose pass would run
/// on the CPU beside the frame, as occlusion culling's default has it; where it
/// doesn't, DX12 with flat page groups says why (`loses_base_vertex`).
pub(super) fn offer(
    info: &wgpu::AdapterInfo,
    supported: bool,
    flat_page_groups: bool,
) -> GpuCullingOffer {
    match (supported, super::spares_software(info)) {
        (false, _) if loses_base_vertex(info, flat_page_groups) => GpuCullingOffer::Dx12,
        (false, _) => GpuCullingOffer::Unsupported,
        (true, true) => GpuCullingOffer::Software,
        (true, false) => GpuCullingOffer::Offered,
    }
}

/// A buffer that is recreated larger when it must hold more.
struct Grown {
    buffer: wgpu::Buffer,
    bytes: u64,
    /// The size `new` made: what `reset` gives back (#19332).
    start: u64,
    label: &'static str,
    usage: wgpu::BufferUsages,
}

impl Grown {
    fn new(
        device: &wgpu::Device,
        label: &'static str,
        bytes: u64,
        usage: wgpu::BufferUsages,
    ) -> Option<Self> {
        Some(Self {
            buffer: try_create(device, label, bytes, usage)?,
            bytes,
            start: bytes,
            label,
            usage,
        })
    }
    /// Back to the size `new` made, for a world that left (#19332): `false` where the
    /// device has no room for it, the grown buffer kept.
    fn reset(&mut self, device: &wgpu::Device) -> bool {
        if self.bytes <= self.start {
            return true;
        }
        let Some(buffer) = try_create(device, self.label, self.start, self.usage) else {
            return false;
        };
        self.buffer = buffer;
        self.bytes = self.start;
        true
    }
    /// Room for `bytes`, in a power of two within the device's limits:
    /// `Some(true)` when the buffer was made anew (its contents lost), `None`
    /// past the limits or when the memory for it is missing.
    fn reserve(&mut self, device: &wgpu::Device, bytes: u64) -> Option<bool> {
        if bytes <= self.bytes {
            return Some(false);
        }
        let limits = device.limits();
        let mut limit = limits.max_buffer_size;
        if self.usage.contains(wgpu::BufferUsages::STORAGE) {
            limit = limit.min(limits.max_storage_buffer_binding_size);
        }
        if bytes > limit {
            return None;
        }
        let size = bytes.next_power_of_two().min(limit & !3);
        self.buffer = try_create(device, self.label, size, self.usage)?;
        self.bytes = size;
        Some(true)
    }
    /// `reserve`, keeping what the buffer held (`runs`' stamps).
    fn reserve_keeping(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        bytes: u64,
    ) -> Option<bool> {
        let (old, old_bytes) = (self.buffer.clone(), self.bytes);
        let made = self.reserve(device, bytes)?;
        if made {
            encoder.copy_buffer_to_buffer(&old, 0, &self.buffer, 0, old_bytes);
        }
        Some(made)
    }
}

/// The section table as the CPU keeps it, by id, and what changed since
/// `GpuCulling::prepare` last wrote it.
#[derive(Default)]
pub(super) struct Records {
    records: Vec<Record>,
    /// Free ids below the table's end, a bit each (64 a word, lowest bit first).
    free: Vec<u64>,
    /// No free id is below `64 *` this.
    first_free: usize,
    /// Ids changed since, unless there were too many to list (`all_dirty`).
    dirty: Vec<u32>,
    all_dirty: bool,
    /// Per arena page, the records on it.
    page_sections: Vec<u32>,
    /// The records flagged `FADING`.
    fading: u32,
}

impl Records {
    /// A resident section with solid quads, `record` (`SectionGpu::record`):
    /// its id, the lowest free one or a new one.
    pub fn insert(&mut self, record: Record) -> u32 {
        debug_assert!(record.page().is_some(), "a record names its page");
        let id = match self.take_free() {
            Some(id) => id,
            None => {
                self.records.push(Record::FREE);
                self.records.len() as u32 - 1
            }
        };
        self.records[id as usize] = record;
        self.add_to(record.key[3] as u32);
        self.fading += u32::from(record.is_fading());
        self.mark(id);
        id
    }
    /// The section with `id` went.
    pub fn remove(&mut self, id: u32) {
        self.remove_all([id]);
    }
    /// The sections with `ids` went, a bit set for each (a teleport frees tens of
    /// thousands at once, `Renderer::remove_columns_at_once`). Each is marked, so
    /// the GPU has it free before the pass next culls: the pass keeps any record
    /// in view, and a stale one would draw quads that are gone or another
    /// section's.
    pub fn remove_all(&mut self, ids: impl IntoIterator<Item = u32>) {
        for id in ids {
            let page = self.records.get(id as usize).and_then(Record::page);
            debug_assert!(page.is_some(), "no record {id} to remove");
            let Some(page) = page else {
                continue;
            };
            self.page_sections[page as usize] -= 1;
            self.fading -= u32::from(self.records[id as usize].is_fading());
            self.records[id as usize] = Record::FREE;
            // shortcut: a teleport frees more than `DIRTY_LIMIT`, so `prepare` writes the
            // whole table (0.6-2.6 ms at render distance 64); upgrade to a list of freed ids
            // the pass reads, a word each, if those frames need it.
            self.mark(id);
            let word = id as usize / 64;
            if self.free.len() <= word {
                self.free.resize(word + 1, 0);
            }
            self.free[word] |= 1 << (id % 64);
            self.first_free = self.first_free.min(word);
        }
        // Free ids at the end leave the table, so the pass tests fewer.
        while self.records.last().is_some_and(|r| r.page().is_none()) {
            self.records.pop();
            let id = self.records.len();
            self.free[id / 64] &= !(1 << (id % 64));
        }
        self.free.truncate(self.records.len().div_ceil(64));
        self.first_free = self.first_free.min(self.free.len());
    }
    /// The lowest free id, taken.
    fn take_free(&mut self) -> Option<u32> {
        while let Some(&word) = self.free.get(self.first_free) {
            if word != 0 {
                self.free[self.first_free] = word & (word - 1);
                return Some((self.first_free * 64) as u32 + word.trailing_zeros());
            }
            self.first_free += 1;
        }
        None
    }
    /// The section with `id` moved to vertex `start` of page `page`, its quads
    /// with it (`move_off_page`).
    pub fn relocate(&mut self, id: u32, page: u32, start: u64) {
        let from = self.records.get(id as usize).and_then(Record::page);
        debug_assert!(from.is_some(), "no record {id} to move");
        let Some(from) = from else {
            return;
        };
        let record = &mut self.records[id as usize];
        record.key[3] = page as i32;
        record.a[0] = start as u32;
        self.page_sections[from as usize] -= 1;
        self.add_to(page);
        self.mark(id);
    }
    /// The section with `id` began to draw faded, or stopped (gfx.rs
    /// `SectionGpu::gpu_fading`): its record is `FADING` when `on`.
    pub fn set_fading(&mut self, id: u32, on: bool) {
        let page = self.records.get(id as usize).and_then(Record::page);
        debug_assert!(page.is_some(), "no record {id} to flag");
        if page.is_none() || self.records[id as usize].is_fading() == on {
            return;
        }
        self.records[id as usize].a[3] ^= FADING;
        if on {
            self.fading += 1;
        } else {
            self.fading -= 1;
        }
        self.mark(id);
    }
    /// Every section went.
    pub fn clear(&mut self) {
        self.records.clear();
        self.free.clear();
        self.first_free = 0;
        self.dirty.clear();
        self.all_dirty = false;
        self.page_sections.clear();
        self.fading = 0;
    }
    /// A world left (`Renderer::release_world_memory`): as `clear`, and the tables a
    /// world grew give their room back (#19332).
    pub fn release(&mut self) {
        self.clear();
        self.shrink_to_fit();
    }
    /// Gives back the capacity a larger view grew the tables to but the
    /// records that left no longer use (`Renderer::release_settled_memory`,
    /// #19332): live records keep their ids.
    pub fn shrink_to_fit(&mut self) {
        self.records.shrink_to_fit();
        self.free.shrink_to_fit();
        self.page_sections.shrink_to_fit();
        self.dirty.shrink_to_fit();
    }
    /// The sections with a record.
    #[cfg(any(test, debug_assertions))]
    pub fn live(&self) -> usize {
        let free: u32 = self.free.iter().map(|word| word.count_ones()).sum();
        self.records.len() - free as usize
    }
    /// The sections whose record is `FADING`, which the CPU draws.
    pub fn fading(&self) -> u32 {
        self.fading
    }
    /// The record of the section with `id`; `None` for a free id.
    #[cfg(any(test, debug_assertions))]
    pub fn at(&self, id: u32) -> Option<&Record> {
        self.records.get(id as usize).filter(|r| r.page().is_some())
    }
    #[cfg(any(test, debug_assertions))]
    pub fn page_sections(&self) -> &[u32] {
        &self.page_sections
    }
    /// The table's end: the ids the pass tests.
    fn ids(&self) -> u32 {
        self.records.len() as u32
    }
    fn add_to(&mut self, page: u32) {
        let page = page as usize;
        if self.page_sections.len() <= page {
            self.page_sections.resize(page + 1, 0);
        }
        self.page_sections[page] += 1;
    }
    fn mark(&mut self, id: u32) {
        if self.all_dirty {
            return;
        }
        if self.dirty.len() >= DIRTY_LIMIT {
            self.all_dirty = true;
            self.dirty.clear();
        } else {
            self.dirty.push(id);
        }
    }
}

/// The flagged sections by when their fade is over at the latest (gfx.rs
/// `SectionGpu::fade_end`), for gfx.rs `mark_fades` to look at them again
/// then, and the chunk fade-in time their flags were decided with: `None`
/// until a frame has decided them, just after GPU culling was switched on.
/// The ends of sections that went or were handed back are skipped as they come.
#[derive(Default)]
pub(super) struct Fades {
    due: BinaryHeap<Reverse<(Instant, SectionKey)>>,
    pub fade_ms: Option<u64>,
}

impl Fades {
    /// The section at `key` is looked at again at `end`.
    pub fn push(&mut self, end: Instant, key: SectionKey) {
        self.due.push(Reverse((end, key)));
    }
    /// The section of the earliest end at or before `now`, taken out.
    pub fn pop_due(&mut self, now: Instant) -> Option<SectionKey> {
        let &Reverse((end, key)) = self.due.peek()?;
        if end > now {
            return None;
        }
        self.due.pop();
        Some(key)
    }
    /// Every end goes; `fade_ms` stays.
    pub fn clear(&mut self) {
        self.due.clear();
    }
    /// As `clear`, the heap a world filled giving its room back (#19332).
    pub fn release(&mut self) {
        self.clear();
        self.due.shrink_to_fit();
    }
    /// The sections an end is waited for.
    #[cfg(debug_assertions)]
    pub fn pending(&self) -> impl Iterator<Item = SectionKey> {
        self.due.iter().map(|r| r.0.1)
    }
}

/// One GPU frame's statistics on their way back: `counts[..STATS]`, and what
/// the CPU drew of the same frame.
struct Readback {
    buffer: wgpu::Buffer,
    state: Arc<AtomicU8>,
    /// Its frame (gfx.rs `frame_serial`), and the CPU's part of its statistics:
    /// the sections it drew that the pass didn't count, its section draws, and
    /// every draw call.
    frame: u64,
    cpu: [usize; 3],
    /// Its frame occluded: its counts carry the test's.
    occluded: bool,
}

/// Early-depth fragment entry point appended only on the `Early` raster fallback
/// (kept out of `gpu_occlusion.wgsl` so compute Hi-Z validates without `EARLY_DEPTH_TEST`
/// on Metal, DirectX 12 and Adreno).
const EARLY_FS_BOX: &str = "
@fragment
@early_depth_test(force)
fn fs_box(in: BoxOut) -> @location(0) vec4<f32> {
    let at = in.id * RUN_WORDS + SEEN_WORD;
    if box_runs[at] != params.occl.x {
        box_runs[at] = params.occl.x;
    }
    return vec4(0.0);
}
";

/// Compute Hi-Z pipelines for GPU culling's occlusion test (`prepare_boxes` + `test_boxes`).
struct HizTest {
    prepare: wgpu::ComputePipeline,
    test: wgpu::ComputePipeline,
}

/// Which occlusion test backend `GpuCulling` creates.
enum OcclusionTest<'a> {
    Early(wgpu::TextureFormat),
    Hiz(&'a wgpu::BindGroupLayout),
}

/// The occlusion test (`gpu_occlusion.wgsl`): its boxes' pipeline (either compute
/// Hi-Z or early-depth raster fallback) and bind group, and phase 2's passes
/// (`count2`, `scan2`, `scatter2`).
struct BoxTest {
    pipeline: Option<wgpu::RenderPipeline>,
    hiz: Option<HizTest>,
    layout: wgpu::BindGroupLayout,
    group: Option<wgpu::BindGroup>,
    phase2: [wgpu::ComputePipeline; 3],
}

/// GPU culling's compute stages write their workgroup memory before they read it. Vulkan leaves
/// the zeroing WGSL asks for to the driver, and AMD's compiler for GCN 5 does it in every
/// wave of a workgroup with no barrier after it: among 256 lanes, four waves there, a late
/// wave can erase what an earlier one stored. The scan then counts wrong, and
/// draws can come from slots no section filled this frame (#27799).
const WORKGROUP_WRITTEN_FIRST: wgpu::PipelineCompilationOptions<'static> =
    wgpu::PipelineCompilationOptions {
        constants: &[],
        zero_initialize_workgroup_memory: false,
    };

fn with_subgroups(source: &str, subgroups: bool) -> String {
    if !subgroups {
        return source.to_owned();
    }
    // The scan needs prefixes in local invocation order. WGSL does not require
    // subgroup lanes to be contiguous or in that order. Only reduce the unordered
    // statistics here, with the first active lane contributing each subgroup.
    source.replace(
        "add_counts(quads, hidden_one, hidden_quads);",
        r#"let sq = subgroupAdd(quads);
    let sh = subgroupAdd(hidden_one);
    let shq = subgroupAdd(hidden_quads);
    if subgroupExclusiveAdd(1u) == 0u {
        add_counts(sq, sh, shq);
    }"#,
    )
}

impl BoxTest {
    /// `occlusion`: either the world pass's colour format (`Early` raster fallback)
    /// or `Cull`'s Hi-Z read layout (`Compute` Hi-Z). `None` when the device fails
    /// to make the pipelines: GPU culling then runs without the test.
    fn new(
        device: &wgpu::Device,
        occlusion: OcclusionTest<'_>,
        compute: &wgpu::BindGroupLayout,
        source: &str,
        occlusion_source: &str,
    ) -> Option<Self> {
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
        let memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let entry = |binding, visibility, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let storage = |read_only| wgpu::BufferBindingType::Storage { read_only };
        use wgpu::ShaderStages as S;
        let compute_layouts = [Some(compute)];
        let compute_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("GPU culling phase 2"),
            bind_group_layouts: &compute_layouts,
            ..Default::default()
        });
        let (pipeline, hiz, layout, module) = match occlusion {
            OcclusionTest::Hiz(hiz_read_layout) => {
                let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("GPU culling Hi-Z test"),
                    entries: &[
                        entry(0, S::COMPUTE, wgpu::BufferBindingType::Uniform),
                        entry(9, S::COMPUTE, storage(true)),
                        entry(10, S::COMPUTE, storage(true)),
                        entry(11, S::COMPUTE, storage(false)),
                        entry(12, S::COMPUTE, storage(true)),
                    ],
                });
                let source = with_subgroups(
                    &[source, occlusion_source].concat(),
                    device.features().contains(wgpu::Features::SUBGROUP),
                );
                let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("GPU culling Hi-Z test"),
                    source: wgpu::ShaderSource::Wgsl(source.into()),
                });
                let prepare = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("GPU culling prepare boxes"),
                    layout: Some(&compute_layout),
                    module: &module,
                    entry_point: Some("prepare_boxes"),
                    compilation_options: Default::default(),
                    cache: None,
                });
                let box_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("GPU culling Hi-Z test"),
                    bind_group_layouts: &[Some(&layout), Some(hiz_read_layout)],
                    ..Default::default()
                });
                let test = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("GPU culling Hi-Z test"),
                    layout: Some(&box_layout),
                    module: &module,
                    entry_point: Some("test_boxes"),
                    compilation_options: Default::default(),
                    cache: None,
                });
                (None, Some(HizTest { prepare, test }), layout, module)
            }
            OcclusionTest::Early(color) => {
                let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("GPU culling occlusion test"),
                    entries: &[
                        entry(0, S::VERTEX_FRAGMENT, wgpu::BufferBindingType::Uniform),
                        entry(9, S::VERTEX, storage(true)),
                        entry(10, S::VERTEX, storage(true)),
                        entry(11, S::FRAGMENT, storage(false)),
                        entry(12, S::VERTEX, storage(true)),
                    ],
                });
                let base_source = [source, occlusion_source, EARLY_FS_BOX].concat();
                let box_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("GPU culling occlusion test boxes"),
                    source: wgpu::ShaderSource::Wgsl(base_source.as_str().into()),
                });
                let source = with_subgroups(
                    &base_source,
                    device.features().contains(wgpu::Features::SUBGROUP),
                );
                let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("GPU culling occlusion test"),
                    source: wgpu::ShaderSource::Wgsl(source.into()),
                });
                let layouts = [Some(&layout)];
                let box_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("GPU culling occlusion test"),
                    bind_group_layouts: &layouts,
                    ..Default::default()
                });
                // cull.rs's `Early` pipeline: front faces against the world pass's
                // reversed depth, without writes.
                let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("GPU culling occlusion test"),
                    layout: Some(&box_layout),
                    vertex: wgpu::VertexState {
                        module: &box_module,
                        entry_point: Some("vs_box"),
                        compilation_options: Default::default(),
                        buffers: &[],
                    },
                    primitive: wgpu::PrimitiveState {
                        cull_mode: Some(wgpu::Face::Back),
                        ..Default::default()
                    },
                    depth_stencil: Some(wgpu::DepthStencilState {
                        format: wgpu::TextureFormat::Depth32Float,
                        depth_write_enabled: Some(false),
                        depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
                        stencil: Default::default(),
                        bias: Default::default(),
                    }),
                    multisample: Default::default(),
                    fragment: Some(wgpu::FragmentState {
                        module: &box_module,
                        entry_point: Some("fs_box"),
                        compilation_options: Default::default(),
                        targets: &[Some(wgpu::ColorTargetState {
                            format: color,
                            blend: None,
                            write_mask: wgpu::ColorWrites::empty(),
                        })],
                    }),
                    multiview_mask: None,
                    cache: None,
                });
                (Some(pipeline), None, layout, module)
            }
        };
        let phase2 = ["count2", "scan2", "scatter2"].map(|entry| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("GPU culling phase 2"),
                layout: Some(&compute_layout),
                module: &module,
                entry_point: Some(entry),
                compilation_options: WORKGROUP_WRITTEN_FIRST,
                cache: None,
            })
        });
        let memory = pollster::block_on(memory.pop());
        let internal = pollster::block_on(internal.pop());
        let validation = pollster::block_on(validation.pop());
        if let Some(e) = memory.or(internal).or(validation) {
            log::warn!("Horizon renderer: GPU culling's occlusion test unavailable ({e})");
            return None;
        }
        Some(Self {
            pipeline,
            hiz,
            layout,
            group: None,
            phase2,
        })
    }

    /// Its bind group: the parameters, then the test list (`counts`), the
    /// origins, the stamps (`runs`) and the records.
    fn bind(&self, device: &wgpu::Device, buffers: [&wgpu::Buffer; 5]) -> wgpu::BindGroup {
        let entries = [
            wgpu::BindGroupEntry {
                binding: 0,
                resource: buffers[0].as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 9,
                resource: buffers[1].as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 10,
                resource: buffers[2].as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 11,
                resource: buffers[3].as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 12,
                resource: buffers[4].as_entire_binding(),
            },
        ];
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("GPU culling occlusion test"),
            layout: &self.layout,
            entries: &entries,
        })
    }
}

/// The pass, its buffers and the records it draws from: made when GPU culling
/// is switched on, dropped when it is switched off.
pub(super) struct GpuCulling {
    /// `gpu_culling.wgsl`'s entry points: apply, cull, scan, scatter.
    pipelines: [wgpu::ComputePipeline; 4],
    layout: wgpu::BindGroupLayout,
    params: wgpu::Buffer,
    sections: Grown,
    tables: Grown,
    updates: Grown,
    counts: Grown,
    draws: Grown,
    origins: Grown,
    runs: Grown,
    /// Cave culling's graph, its `Reach::bits`.
    reach: Grown,
    /// The generation `reach` holds (`Reach::generation`); `None` until it is
    /// written, or after it was made anew.
    reach_generation: Option<u64>,
    /// Dropped as soon as one of its buffers is made anew.
    group: Option<wgpu::BindGroup>,
    /// What `sections` holds once `prepare` writes it; a field of its own, so
    /// that the arena's compaction moves records while it borrows the
    /// renderer's other fields.
    pub records: Records,
    /// When the flagged records' fades end, a field of its own as `records`
    /// is: gfx.rs `mark_fades` takes both beside the renderer's sections.
    pub fades: Fades,
    /// This frame's pages with records: (page, first draw of its region, the
    /// region's size).
    pages: Vec<(u32, u32, u32)>,
    /// This frame's ids to test, records to `apply`, and pages the counts
    /// cover (at least one).
    ids: u32,
    n_updates: u32,
    pass_pages: u32,
    /// This frame's updates and table words, kept for their room.
    scratch: Vec<Update>,
    words: Vec<u32>,
    /// The statistics on their way back (`Readback`), the next one to copy
    /// into, and this frame's copy.
    readbacks: Vec<Readback>,
    next: usize,
    current: Option<usize>,
    /// The occlusion test, where the device can run it (Vulkan, with cull.rs's
    /// test forced early: `Cull::early`).
    test: Option<BoxTest>,
    /// Advanced by every frame that may occlude (never 0); the newest share of
    /// quads the test hid, with its frame; whether this frame occludes; and the
    /// newest result's boxes not seen and tested.
    stamp: u32,
    share: (u64, f32),
    occluding: bool,
    hidden: Option<[usize; 2]>,
}

impl GpuCulling {
    /// `None` when the device fails to make the pipelines or the memory for the
    /// buffers is missing (caught, not raised: raised errors are fatal). `test`:
    /// the world pass's colour format, where frames run the `Early` raster test.
    pub fn new(device: &wgpu::Device, test: Option<wgpu::TextureFormat>) -> Option<Self> {
        Self::create(device, test.map(OcclusionTest::Early))
    }

    /// As [`Self::new`], using `Cull`'s conservative reversed-Z Hi-Z compute
    /// pyramid (`hiz_read_layout`) for occlusion testing across Vulkan, Metal
    /// and DirectX 12.
    pub fn new_hiz(device: &wgpu::Device, hiz_read_layout: &wgpu::BindGroupLayout) -> Option<Self> {
        Self::create(device, Some(OcclusionTest::Hiz(hiz_read_layout)))
    }

    fn create(device: &wgpu::Device, test: Option<OcclusionTest<'_>>) -> Option<Self> {
        Self::create_with_shaders(
            device,
            test,
            include_str!("gpu_culling.wgsl"),
            include_str!("gpu_occlusion.wgsl"),
        )
    }

    fn create_with_shaders(
        device: &wgpu::Device,
        test: Option<OcclusionTest<'_>>,
        source: &str,
        occlusion_source: &str,
    ) -> Option<Self> {
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
        let memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let storage =
            |binding, read_only| entry(binding, wgpu::BufferBindingType::Storage { read_only });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("GPU culling"),
            entries: &[
                entry(0, wgpu::BufferBindingType::Uniform),
                storage(1, false),
                storage(2, true),
                storage(3, true),
                storage(4, false),
                storage(5, false),
                storage(6, false),
                storage(7, false),
                storage(8, true),
            ],
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("GPU culling"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("GPU culling"),
            bind_group_layouts: &[Some(&layout)],
            ..Default::default()
        });
        let pipelines = ["apply", "cull", "scan", "scatter"].map(|entry| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("GPU culling"),
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some(entry),
                compilation_options: WORKGROUP_WRITTEN_FIRST,
                cache: None,
            })
        });
        let memory = pollster::block_on(memory.pop());
        let internal = pollster::block_on(internal.pop());
        let validation = pollster::block_on(validation.pop());
        if let Some(e) = memory.or(internal).or(validation) {
            log::warn!("Horizon renderer: GPU culling unavailable ({e})");
            return None;
        }
        let test = test.and_then(|occlusion| {
            BoxTest::new(device, occlusion, &layout, source, occlusion_source)
        });
        use wgpu::BufferUsages as U;
        let readbacks = (0..READBACKS)
            .map(|_| {
                Some(Readback {
                    buffer: try_create(
                        device,
                        "GPU culling statistics",
                        STATS * 4,
                        U::MAP_READ | U::COPY_DST,
                    )?,
                    state: Arc::new(AtomicU8::new(FREE)),
                    frame: 0,
                    cpu: [0; 3],
                    occluded: false,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            pipelines,
            layout,
            params: try_create(
                device,
                "GPU culling params",
                std::mem::size_of::<Params>() as u64,
                U::UNIFORM | U::COPY_DST,
            )?,
            sections: Grown::new(
                device,
                "GPU culling sections",
                1024 * Record::BYTES,
                U::STORAGE | U::COPY_DST,
            )?,
            tables: Grown::new(
                device,
                "GPU culling tables",
                1 << 14,
                U::STORAGE | U::COPY_DST,
            )?,
            updates: Grown::new(
                device,
                "GPU culling updates",
                1024 * Update::BYTES,
                U::STORAGE | U::COPY_DST,
            )?,
            counts: Grown::new(
                device,
                "GPU culling counts",
                (STATS + 64) * 4,
                // The counts are copied out for the statistics (`copy_stats`).
                U::STORAGE | U::INDIRECT | U::COPY_DST | U::COPY_SRC,
            )?,
            draws: Grown::new(
                device,
                "GPU culling draws",
                4096 * 20,
                U::STORAGE | U::INDIRECT | TEST_READ,
            )?,
            origins: Grown::new(
                device,
                "GPU culling origins",
                1024 * 16,
                U::VERTEX | U::STORAGE | TEST_READ,
            )?,
            // Kept when it grows (`reserve_keeping`): it holds the stamps.
            runs: Grown::new(
                device,
                "GPU culling runs",
                1024 * RUN_WORDS * 4,
                U::STORAGE | U::COPY_SRC | U::COPY_DST,
            )?,
            // Room for render distance 64's graph, 57.5 KB.
            reach: Grown::new(
                device,
                "GPU culling reach",
                1 << 16,
                U::STORAGE | U::COPY_DST,
            )?,
            reach_generation: None,
            group: None,
            records: Records::default(),
            fades: Fades::default(),
            pages: Vec::new(),
            ids: 0,
            n_updates: 0,
            pass_pages: 1,
            scratch: Vec::new(),
            words: Vec::new(),
            readbacks,
            next: 0,
            current: None,
            test,
            stamp: 0,
            // cull.rs's start: culling until a result says otherwise.
            share: (0, 1.0),
            occluding: false,
            hidden: None,
        })
    }

    /// Records the frame's uploads into `encoder` and clears its counts, before
    /// the walk: the records that changed (through the queue when the whole
    /// table goes), the origins along each axis and the frustum planes' terms
    /// (`tables`), the pages' regions, cave culling's graph when its generation
    /// moved, and the parameters. Then `dispatch` and the world pass's `draw`.
    /// Unless the frame is `Prepared::Gpu`, nothing is written, and nothing of
    /// the frame is dispatched or drawn.
    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &Queue,
        uploads: &mut Uploads,
        encoder: &mut wgpu::CommandEncoder,
        input: &FrameInputs<'_>,
        timing: Option<&mut PassTiming>,
    ) -> Prepared {
        self.pages.clear();
        self.ids = 0;
        self.n_updates = 0;
        self.occluding = false;
        self.prepare_buffers(device, queue, uploads, encoder, input, timing)
            .unwrap_or(Prepared::OutOfMemory)
    }

    fn prepare_buffers(
        &mut self,
        device: &wgpu::Device,
        queue: &Queue,
        uploads: &mut Uploads,
        encoder: &mut wgpu::CommandEncoder,
        input: &FrameInputs<'_>,
        mut timing: Option<&mut PassTiming>,
    ) -> Option<Prepared> {
        // Every buffer grows before anything is written. One made anew drops
        // the bind group at once, and a new section table needs every record:
        // a failure later, or a frame the CPU draws, keeps both for the next.
        let ids = self.records.ids();
        if self
            .sections
            .reserve(device, u64::from(ids) * Record::BYTES)?
        {
            self.group = None;
            self.records.all_dirty = true;
        }
        // The changed records, each once; ids past the end left with the
        // records they held.
        self.scratch.clear();
        if !self.records.all_dirty {
            let Records { records, dirty, .. } = &mut self.records;
            dirty.sort_unstable();
            dirty.dedup();
            let changed = dirty.iter().filter(|&&id| id < ids);
            self.scratch.extend(changed.map(|&id| Update {
                id: [id, 0, 0, 0],
                record: records[id as usize],
            }));
        }
        // The table words: the origins, the frustum planes' terms and the eye's
        // keys (`tables`), then each page's region.
        let planes = tables(input, &mut self.words);
        let regions = self.words.len() as u32;
        let pass_pages = self.records.page_sections.len().max(1) as u32;
        // A region has room for every draw of every record on its page.
        let total = RUNS * self.records.page_sections.iter().sum::<u32>();
        // The statistics, each page's count in both phases, each block's per
        // (page, distance band) in both phases, then where the test exists the
        // boxes to test.
        let blocks = u64::from(ids.div_ceil(WORKGROUP));
        let buckets = u64::from(pass_pages) * BANDS;
        let phase1_end = STATS + u64::from(pass_pages) * 2 + buckets * blocks;
        let tests_at = phase1_end + buckets * blocks;
        let count_words = match self.test {
            Some(_) => tests_at + u64::from(ids),
            None => phase1_end,
        };
        for (buffer, bytes) in [
            (&mut self.updates, self.scratch.len() as u64 * Update::BYTES),
            (&mut self.origins, u64::from(ids) * 16),
            (&mut self.tables, u64::from(regions + 2 * pass_pages) * 4),
            (&mut self.counts, count_words * 4),
            (&mut self.draws, u64::from(total.max(1)) * 20),
        ] {
            if buffer.reserve(device, bytes)? {
                self.group = None;
            }
        }
        if self
            .runs
            .reserve_keeping(device, encoder, u64::from(ids) * RUN_WORDS * 4)?
        {
            self.group = None;
        }
        // A copy of the graph made anew holds none.
        if let Some(r) = &input.reach
            && self.reach.reserve(device, r.bits.len() as u64 * 4)?
        {
            self.group = None;
            self.reach_generation = None;
        }
        // The planes past what the test's integers hold, or an eye no key
        // orders: the CPU draws the frame, and the records that changed wait
        // for the next.
        let Some(params) = planes else {
            return Some(Prepared::Cpu);
        };
        // Occlusion, by cull.rs's gate over the share the newest test hid.
        let mut occl = 0;
        if self.test.is_some() && input.occlude {
            self.stamp = self.stamp.wrapping_add(1).max(1);
            let (occludes, probe) = super::cull::gate(self.share.1, self.stamp);
            if occludes && ids > 0 {
                self.occluding = true;
                occl = OCCLUDE | if probe { PROBE } else { 0 };
            }
        }
        let uploading = timing
            .as_mut()
            .and_then(|t| t.encoder_begin(encoder, "GPU culling uploads"));
        if self.records.all_dirty {
            // The whole table, after it grew or more records changed than
            // updates take (GPU culling switched on in a loaded world, a
            // teleport). Through the queue, which waits for the frame on the
            // submit thread once, rather than the belt, which would keep a
            // staging buffer this large for good.
            if ids > 0 {
                queue.write_buffer(
                    &self.sections.buffer,
                    0,
                    bytemuck::cast_slice(&self.records.records),
                );
            }
        } else {
            uploads.buffer(
                encoder,
                &self.updates.buffer,
                0,
                bytemuck::cast_slice(&self.scratch),
            );
        }
        self.records.dirty.clear();
        self.records.all_dirty = false;
        let (sizes, mut first) = (&self.records.page_sections, 0);
        for page in 0..pass_pages {
            let size = RUNS * sizes.get(page as usize).copied().unwrap_or(0);
            self.words.extend([first, size]);
            if size > 0 {
                self.pages.push((page, first, size));
            }
            first += size;
        }
        uploads.buffer(
            encoder,
            &self.tables.buffer,
            0,
            bytemuck::cast_slice(&self.words),
        );
        let mut params = Params {
            ids,
            updates: self.scratch.len() as u32,
            pages: pass_pages,
            regions,
            occl: [self.stamp, tests_at as u32, 0, 0],
            view_proj: input.view_proj.to_cols_array_2d(),
            ..params
        };
        params.flags |= occl;
        if let Some(r) = &input.reach {
            if self.reach_generation != Some(r.generation) {
                // Through the belt: a search lands every few frames while the
                // camera moves or sections load, and a write through the queue
                // waits for the submit thread.
                uploads.buffer(encoder, &self.reach.buffer, 0, bytemuck::cast_slice(r.bits));
                self.reach_generation = Some(r.generation);
            }
            params.reach = [r.from_x, r.from_z, r.radius, r.y0];
            (params.reach_height, params.reach_sections) = (r.height, r.sections);
            params.flags |= REACH | if r.sky_reached { SKY } else { 0 };
        }
        uploads.buffer(encoder, &self.params, 0, bytemuck::bytes_of(&params));
        // A frame that occludes reads phase 2's blocks too; the boxes to test
        // are written before they are read.
        let cleared = if self.occluding { tests_at } else { phase1_end };
        encoder.clear_buffer(&self.counts.buffer, 0, Some(cleared * 4));
        if let Some(t) = timing {
            t.encoder_end(encoder, uploading);
        }
        if self.group.is_none() {
            self.group = Some(self.bind(device));
            if let Some(test) = &mut self.test {
                test.group = Some(test.bind(
                    device,
                    [
                        &self.params,
                        &self.counts.buffer,
                        &self.origins.buffer,
                        &self.runs.buffer,
                        &self.sections.buffer,
                    ],
                ));
            }
        }
        self.ids = ids;
        self.n_updates = params.updates;
        self.pass_pages = pass_pages;
        Some(Prepared::Gpu)
    }

    fn bind(&self, device: &wgpu::Device) -> wgpu::BindGroup {
        fn entry(binding: u32, buffer: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
            wgpu::BindGroupEntry {
                binding,
                resource: buffer.as_entire_binding(),
            }
        }
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("GPU culling"),
            layout: &self.layout,
            entries: &[
                entry(0, &self.params),
                entry(1, &self.sections.buffer),
                entry(2, &self.tables.buffer),
                entry(3, &self.updates.buffer),
                entry(4, &self.counts.buffer),
                entry(5, &self.draws.buffer),
                entry(6, &self.origins.buffer),
                entry(7, &self.runs.buffer),
                entry(8, &self.reach.buffer),
            ],
        })
    }

    /// The pass, after `prepare`: the changed records into the table, then the
    /// draws of the sections it keeps.
    pub fn dispatch(&self, encoder: &mut wgpu::CommandEncoder, timing: Option<&mut PassTiming>) {
        let Some(group) = self.group.as_ref().filter(|_| self.ids > 0) else {
            return;
        };
        let [apply, cull, scan, scatter] = &self.pipelines;
        let blocks = self.ids.div_ceil(WORKGROUP);
        let rows = [blocks.min(ROW), blocks.div_ceil(ROW)];
        let updates = [self.n_updates.div_ceil(WORKGROUP), 1];
        let (mut apply, mut cull) = (step(group, apply, updates), step(group, cull, rows));
        let pages = [self.pass_pages, 1];
        let (mut scan, mut scatter) = (step(group, scan, pages), step(group, scatter, rows));
        compute_parts(
            encoder,
            timing,
            "GPU culling",
            &mut [
                ("apply", &mut apply),
                ("cull", &mut cull),
                ("scan", &mut scan),
                ("scatter", &mut scatter),
            ],
        );
    }

    /// The kept sections' solid draws, a count draw per page, with the quad
    /// indices bound. Leaves the origins at vertex slot 1. `group`: the page's group 1 for
    /// pipelines that read the page themselves (`Flat::page_group`), else none.
    /// `phase`: 0, or 1 after `compact` in a frame that occludes.
    pub fn draw<'a>(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        arena: &Arena,
        group: impl Fn(u32) -> Option<&'a wgpu::BindGroup>,
        phase: u64,
        looks: Option<&super::looks::LookGroups>,
    ) {
        if self.pages.is_empty() {
            return;
        }
        pass.set_vertex_buffer(1, self.origins.buffer.slice(..));
        for &(page, first, size) in &self.pages {
            if let Some(group) = group(page) {
                pass.set_bind_group(1, group, &[]);
            } else {
                pass.set_vertex_buffer(0, arena.buffer(page).slice(..));
            }
            if let Some(looks) = looks {
                pass.set_bind_group(super::looks::GROUP, looks.page(page, false), &[]);
            }
            pass.multi_draw_indexed_indirect_count(
                &self.draws.buffer,
                u64::from(first) * 20,
                &self.counts.buffer,
                (STATS + phase * u64::from(self.pass_pages) + u64::from(page)) * 4,
                size,
            );
        }
    }

    /// Draw calls `draw` makes.
    pub fn draw_calls(&self) -> usize {
        self.pages.len()
    }

    /// Whether the frame occludes (`prepare`): phase 1's `draw`, then `test` in
    /// its pass, `compact` after it, and phase 2's `draw` in the next pass.
    pub fn occluding(&self) -> bool {
        self.occluding
    }

    /// The boxes the newest test read back did not see and those it tested,
    /// and the share of quads it hid (cull.rs `Cull::hidden`).
    pub fn hidden(&self) -> Option<([usize; 2], f32)> {
        self.hidden.map(|h| (h, self.share.1))
    }

    /// Whether this pass's occlusion test runs in compute against `Cull`'s Hi-Z pyramid.
    pub fn uses_hiz(&self) -> bool {
        self.test.as_ref().is_some_and(|t| t.hiz.is_some())
    }

    /// In the world pass after phase 1's draws (`Early` fallback): the listed boxes
    /// against its depth. Leaves the pass's pipeline and group 0 changed.
    pub fn test(&self, pass: &mut wgpu::RenderPass<'_>) {
        if let Some(BoxTest {
            pipeline: Some(pipeline),
            group: Some(group),
            ..
        }) = &self.test
            && self.occluding
        {
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, group, &[]);
            pass.draw_indirect(&self.counts.buffer, BOX * 4);
        }
    }

    /// Between the world passes (compute Hi-Z): compute indirect dispatch dims for
    /// queued boxes and test every queued box against `hiz_read_group`.
    pub fn test_hiz(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        hiz_read_group: &wgpu::BindGroup,
        timing: Option<&mut PassTiming>,
    ) {
        let (
            Some(BoxTest {
                hiz: Some(hiz),
                group: Some(box_group),
                ..
            }),
            Some(compute_group),
        ) = (&self.test, &self.group)
        else {
            return;
        };
        if !self.occluding {
            return;
        }
        let mut prepare = |pass: &mut wgpu::ComputePass<'_>| {
            pass.set_pipeline(&hiz.prepare);
            pass.set_bind_group(0, compute_group, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        };
        let mut test = |pass: &mut wgpu::ComputePass<'_>| {
            pass.set_pipeline(&hiz.test);
            pass.set_bind_group(0, box_group, &[]);
            pass.set_bind_group(1, hiz_read_group, &[]);
            pass.dispatch_workgroups_indirect(&self.counts.buffer, (BOX + 2) * 4);
        };
        compute_parts(
            encoder,
            timing,
            "GPU occlusion boxes",
            &mut [("prepare_boxes", &mut prepare), ("test_boxes", &mut test)],
        );
    }

    /// Between the world passes: phase 2's draws, of the sections the test saw,
    /// into the regions phase 1 drew from.
    pub fn compact(&self, encoder: &mut wgpu::CommandEncoder, timing: Option<&mut PassTiming>) {
        let (Some(test), Some(group)) = (&self.test, &self.group) else {
            return;
        };
        if !self.occluding {
            return;
        }
        let [count2, scan2, scatter2] = &test.phase2;
        let blocks = self.ids.div_ceil(WORKGROUP);
        let rows = [blocks.min(ROW), blocks.div_ceil(ROW)];
        let pages = [self.pass_pages, 1];
        let (mut count, mut scatter) = (step(group, count2, rows), step(group, scatter2, rows));
        let mut scan = step(group, scan2, pages);
        compute_parts(
            encoder,
            timing,
            "GPU culling phase 2",
            &mut [
                ("count2", &mut count),
                ("scan2", &mut scan),
                ("scatter2", &mut scatter),
            ],
        );
    }

    /// After the frame's world passes (phase 2's counts too), in the same
    /// encoder: the pass's counts copied out with
    /// the CPU's part of frame `frame` (`Readback::cpu`), into the next readback
    /// if it is free. While three frames' are on their way, this one's
    /// statistics are never shown.
    pub fn copy_stats(&mut self, encoder: &mut wgpu::CommandEncoder, frame: u64, cpu: [usize; 3]) {
        let r = &mut self.readbacks[self.next];
        if r.state.load(Ordering::Acquire) != FREE {
            return;
        }
        encoder.copy_buffer_to_buffer(&self.counts.buffer, 0, &r.buffer, 0, STATS * 4);
        (r.frame, r.cpu, r.occluded) = (frame, cpu, self.occluding);
        self.current = Some(self.next);
    }

    /// The frame's statistics to read back, started by calling it right after
    /// the frame's submission (gfx's after-submit hook, on the submit thread
    /// when the frame goes there), as `cull::Cull::submitted`.
    /// The whole record table is uploaded again: a frame given up (#13624) dropped the
    /// changed records' updates.
    pub fn forget(&mut self) {
        self.records.all_dirty = true;
    }
    /// A world left (`Renderer::release_world_memory`): its records, fades and the
    /// buffers and lists they grew give their room back, and the next world's frame
    /// binds them anew (#19332).
    pub fn release(&mut self, device: &wgpu::Device) {
        self.group = None;
        if let Some(test) = &mut self.test {
            test.group = None;
        }
        for buffer in [
            &mut self.sections,
            &mut self.tables,
            &mut self.updates,
            &mut self.counts,
            &mut self.draws,
            &mut self.origins,
            &mut self.runs,
            &mut self.reach,
        ] {
            buffer.reset(device);
        }
        self.reach_generation = None;
        self.records.release();
        self.fades.release();
        self.pages.clear();
        self.pages.shrink_to_fit();
        self.scratch.clear();
        self.scratch.shrink_to_fit();
        self.words.clear();
        self.words.shrink_to_fit();
        self.ids = 0;
        self.n_updates = 0;
        self.pass_pages = 0;
        self.hidden = None;
    }
    pub fn submitted(&mut self) -> Option<impl FnOnce() + Send + 'static> {
        let i = self.current.take()?;
        let r = &self.readbacks[i];
        let (buffer, state) = (r.buffer.clone(), r.state.clone());
        state.store(PENDING, Ordering::Release);
        self.next = (i + 1) % READBACKS;
        Some(move || {
            buffer
                .slice(..)
                .map_async(wgpu::MapMode::Read, move |result| {
                    state.store(
                        if result.is_ok() { MAPPED } else { FAILED },
                        Ordering::Release,
                    );
                });
        })
    }

    /// The statistics that came back, their readbacks freed: the newest
    /// frame's, as (frame, [sections drawn, section draws, draw calls]), the
    /// pass's counts added to the CPU's part. Called as a frame starts, so a
    /// copy no submission took (a frame that failed on the way) is dropped.
    pub fn collect(&mut self, device: &wgpu::Device) -> Option<(u64, [usize; 3])> {
        self.current = None;
        if device.poll(wgpu::PollType::Poll).is_err() {
            return None;
        }
        let mut newest: Option<(u64, [usize; 3])> = None;
        for r in &self.readbacks {
            if r.state.load(Ordering::Acquire) != MAPPED {
                continue;
            }
            {
                let Ok(data) = r.buffer.slice(..).get_mapped_range() else {
                    // Device loss can destroy a buffer after its mapping
                    // succeeded; unmapping it would panic (`timing::GpuTimer`).
                    r.state.store(FAILED, Ordering::Release);
                    continue;
                };
                // The mapping need not be 4-byte aligned: read the words unaligned.
                let words: [u32; STATS as usize] =
                    bytemuck::pod_read_unaligned(&data[..STATS as usize * 4]);
                let [kept, draws] = [words[0], words[1]];
                // The newest test's share, for the gate (`prepare`).
                if r.occluded && r.frame > self.share.0 {
                    let quads = words[QUADS].max(1);
                    self.share = (r.frame, words[HIDDEN_QUADS] as f32 / quads as f32);
                    self.hidden = Some([words[HIDDEN] as usize, words[BOX as usize + 1] as usize]);
                }
                let [sections, cpu_draws, calls] = r.cpu;
                if newest.is_none_or(|(frame, _)| r.frame > frame) {
                    newest = Some((
                        r.frame,
                        [sections + kept as usize, cpu_draws + draws as usize, calls],
                    ));
                }
            }
            r.buffer.unmap();
            r.state.store(FREE, Ordering::Release);
        }
        newest
    }
}

#[cfg(test)]
mod tests;

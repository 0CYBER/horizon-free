//! Sub-section meshlet partitioning (#17243 step 1): groups quads within each section into
//! clusters of up to 64 quads (256 vertices, 128 triangles), computing a compact 16-byte
//! descriptor (`MeshletDesc`) per meshlet.
//!
//! Preserves `mesher/sides.rs` bucket ordering and the 24-byte compact layout (`mesher/packed.rs`).
//! Each descriptor packs:
//! - `quad_offset`: u32 (starting quad index in section / arena page)
//! - `quad_count`: u8 (1..=64)
//! - `bucket`: u8 (0..7, corresponding to `Sides::BUCKETS`)
//! - `flags`: u8 (bit 0: cutout quad, bit 1: full-quad vertex fallback, bit 2: unbounded vertices)
//! - `plane_quant`: u8 (quantized plane threshold for directional culling)
//! - `sub_aabb`: [u8; 6] (quantized 4-bit min/max X, Y, Z coordinates [0..16] within the 16x16x16 section)
//! - `padding`: [u8; 2]

use super::Sides;
use std::sync::atomic::{AtomicBool, Ordering};

/// Whether background meshing workers should pre-build [`MeshletDesc`] descriptors alongside
/// `SectionMesh::sort_solid` (`HORIZON_MESH_SHADER=1` on a mesh-shader-capable device).
static PACK_MESHLETS: AtomicBool = AtomicBool::new(false);

pub fn pack_meshlets(on: bool) {
    PACK_MESHLETS.store(on, Ordering::Relaxed);
}

pub fn packing_meshlets() -> bool {
    PACK_MESHLETS.load(Ordering::Relaxed)
}

/// Maximum number of quads grouped into a single meshlet.
/// 64 quads = 256 vertices and 128 triangles, optimal for modern hardware mesh workgroups.
pub const MAX_MESHLET_QUADS: usize = 64;

/// A compact 16-byte descriptor of a sub-section meshlet.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct MeshletDesc {
    /// Starting quad offset in the section / arena page.
    pub quad_offset: u32,
    /// Number of quads in this meshlet (1..=64).
    pub quad_count: u8,
    /// The directional bucket (0..7, see `Sides::BUCKETS`).
    pub bucket: u8,
    /// Flags: bit 0 = is_cutout, bit 1 = contains_full_vertices, bit 2 = unbounded_vertices.
    pub flags: u8,
    /// Quantized plane threshold across the bucket's axis.
    pub plane_quant: u8,
    /// Sub-section bounding box within 16x16x16 (min_x, min_y, min_z, max_x, max_y, max_z, each 0..16).
    pub sub_aabb: [u8; 6],
    /// Reserved alignment padding to 16 bytes.
    pub padding: [u8; 2],
}

impl MeshletDesc {
    pub const FLAG_CUTOUT: u8 = 1 << 0;
    pub const FLAG_FULL_VERTICES: u8 = 1 << 1;
    pub const FLAG_UNBOUNDED: u8 = 1 << 2;

    /// Creates a new meshlet descriptor.
    pub fn new(
        quad_offset: u32,
        quad_count: u8,
        bucket: u8,
        flags: u8,
        plane_quant: u8,
        sub_aabb: [u8; 6],
    ) -> Self {
        Self {
            quad_offset,
            quad_count,
            bucket,
            flags,
            plane_quant,
            sub_aabb,
            padding: [0, 0],
        }
    }

    /// Whether this meshlet contains cutout quads.
    pub fn is_cutout(&self) -> bool {
        self.flags & Self::FLAG_CUTOUT != 0
    }

    /// Whether any vertex in this meshlet extends beyond the representable `0..=255` bounds.
    pub fn is_unbounded(&self) -> bool {
        self.flags & Self::FLAG_UNBOUNDED != 0
    }

    /// Quantized min corner in section coordinates [0..16].
    pub fn min_corner(&self) -> [u8; 3] {
        [self.sub_aabb[0], self.sub_aabb[1], self.sub_aabb[2]]
    }

    /// Quantized max corner in section coordinates [0..16].
    pub fn max_corner(&self) -> [u8; 3] {
        [self.sub_aabb[3], self.sub_aabb[4], self.sub_aabb[5]]
    }

    /// Converts this section-relative meshlet descriptor into a GPU-ready descriptor (`GpuMeshlet`)
    /// by rebasing its `quad_offset` with the section's solid vertex base (`solid_base`).
    ///
    /// - For compact terrain quads in the arena page (`mesher/packed.rs`), `solid_base` is
    ///   `PACKED_BASE + 4 * slot_base`, yielding `vertex_base = PACKED_BASE + 4 * (slot_base + quad_offset)`.
    /// - For uncompressed full-vertex quads, `solid_base` is `4 * quad_base`, yielding
    ///   `vertex_base = 4 * (quad_base + quad_offset)`.
    #[inline]
    pub fn to_gpu(&self, solid_base: u32) -> GpuMeshlet {
        GpuMeshlet {
            vertex_base: solid_base.wrapping_add(self.quad_offset.wrapping_mul(4)),
            quad_count: self.quad_count,
            bucket: self.bucket,
            flags: self.flags,
            plane_quant: self.plane_quant,
            sub_aabb: self.sub_aabb,
            padding: [0, 0],
        }
    }
}

/// GPU representation of a meshlet descriptor as bound to `@group(2) @binding(0)` in `terrain_mesh.wgsl`.
///
/// Has the exact same 16-byte size and field alignment as `MeshletDesc`, but stores an absolute encoded
/// base vertex index (`vertex_base`) instead of a section-relative quad offset.
///
/// Binary layout (16 bytes, `[u32; 4]` / `vec4<u32>` in WGSL):
/// - `desc.x`: `vertex_base: u32` (`PACKED_BASE + 4 * slot` or uncompressed vertex index).
/// - `desc.y`: `quad_count: u8` (bits 0..7) | `bucket: u8` (bits 8..15) | `flags: u8` (bits 16..23) | `plane_quant: u8` (bits 24..31).
/// - `desc.z`: `min_x: u8` (0..7) | `min_y: u8` (8..15) | `min_z: u8` (16..23) | `max_x: u8` (24..31).
/// - `desc.w`: `max_y: u8` (0..7) | `max_z: u8` (8..15) | `padding: [u8; 2]` (16..31).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct GpuMeshlet {
    /// Starting encoded vertex base index for the first quad in this meshlet.
    pub vertex_base: u32,
    /// Number of quads in this meshlet (1..=64).
    pub quad_count: u8,
    /// The directional bucket (0..7, see `Sides::BUCKETS`).
    pub bucket: u8,
    /// Flags: bit 0 = is_cutout, bit 1 = contains_full_vertices, bit 2 = unbounded_vertices.
    pub flags: u8,
    /// Quantized plane threshold across the bucket's axis.
    pub plane_quant: u8,
    /// Sub-section bounding box within 16x16x16 (min_x, min_y, min_z, max_x, max_y, max_z, each 0..16).
    pub sub_aabb: [u8; 6],
    /// Reserved alignment padding to 16 bytes.
    pub padding: [u8; 2],
}

impl GpuMeshlet {
    /// Creates a new GPU meshlet descriptor.
    pub fn new(
        vertex_base: u32,
        quad_count: u8,
        bucket: u8,
        flags: u8,
        plane_quant: u8,
        sub_aabb: [u8; 6],
    ) -> Self {
        Self {
            vertex_base,
            quad_count,
            bucket,
            flags,
            plane_quant,
            sub_aabb,
            padding: [0, 0],
        }
    }

    /// Whether this meshlet contains cutout quads.
    pub fn is_cutout(&self) -> bool {
        self.flags & MeshletDesc::FLAG_CUTOUT != 0
    }

    /// Whether any vertex in this meshlet extends beyond the representable `0..=255` bounds.
    pub fn is_unbounded(&self) -> bool {
        self.flags & MeshletDesc::FLAG_UNBOUNDED != 0
    }

    /// Quantized min corner in section coordinates [0..16].
    pub fn min_corner(&self) -> [u8; 3] {
        [self.sub_aabb[0], self.sub_aabb[1], self.sub_aabb[2]]
    }

    /// Quantized max corner in section coordinates [0..16].
    pub fn max_corner(&self) -> [u8; 3] {
        [self.sub_aabb[3], self.sub_aabb[4], self.sub_aabb[5]]
    }
}

/// Quantizes a lower-bound coordinate in `[0.0, 255.0]` to `u8`, matching piecewise
/// `floor().clamp(0, 15)` on `0.0..=16.0` and `floor().clamp(16, 254)` on `16.0..=255.0`
/// without calling libm `floorf`.
#[inline]
fn quantize_lo(v: f32) -> u8 {
    (v as u8).min(254) - u8::from(v == 16.0)
}

/// Quantizes an upper-bound coordinate in `[0.0, 255.0]` to `u8`, matching piecewise
/// `ceil().clamp(1, 16)` on `0.0..=16.0` and `ceil().clamp(17, 255)` on `16.0..=255.0`
/// without calling libm `ceilf`.
#[inline]
fn quantize_hi(v: f32) -> u8 {
    let i = v as u8;
    (i + u8::from(f32::from(i) < v)).max(1)
}

/// Bounding box helper for building quantized sub-AABBs [0..16] (or conservative bounds up to 255).
/// Accumulates branchless float extrema across vertices and quantizes once at [`Self::build`].
#[derive(Clone, Copy, Debug)]
pub struct SubAabbBuilder {
    min_f: [f32; 3],
    max_f: [f32; 3],
    pub unbounded: bool,
}

impl Default for SubAabbBuilder {
    fn default() -> Self {
        Self {
            min_f: [f32::INFINITY; 3],
            max_f: [f32::NEG_INFINITY; 3],
            unbounded: false,
        }
    }
}

impl SubAabbBuilder {
    /// Expands the bounding box with a block coordinate inside a 16x16x16 section.
    #[inline]
    pub fn include_block(&mut self, x: u8, y: u8, z: u8) {
        let coords = [x.min(15), y.min(15), z.min(15)];
        for axis in 0..3 {
            let lo = f32::from(coords[axis]);
            let hi = f32::from(coords[axis] + 1);
            if lo < self.min_f[axis] {
                self.min_f[axis] = lo;
            }
            if hi > self.max_f[axis] {
                self.max_f[axis] = hi;
            }
        }
    }

    /// Expands the bounding box using a quad's four section-local vertices.
    #[inline]
    pub fn include_vertices(&mut self, quad: &[super::TerrainVertex; 4]) {
        let p0 = quad[0].pos;
        let p1 = quad[1].pos;
        let p2 = quad[2].pos;
        let p3 = quad[3].pos;
        let mut qmin = p0;
        let mut qmax = p0;
        for p in [p1, p2, p3] {
            for axis in 0..3 {
                let c = p[axis];
                if c < qmin[axis] {
                    qmin[axis] = c;
                }
                if c > qmax[axis] {
                    qmax[axis] = c;
                }
            }
        }
        // Any NaN coordinate makes `sum` NaN so `sum >= 0.0` is false; without NaN,
        // `qmin`/`qmax` hold the exact extrema across all four vertices.
        let sum = (p0[0] + p0[1] + p0[2])
            + (p1[0] + p1[1] + p1[2])
            + (p2[0] + p2[1] + p2[2])
            + (p3[0] + p3[1] + p3[2]);
        if sum >= 0.0
            && qmin[0] >= 0.0
            && qmin[1] >= 0.0
            && qmin[2] >= 0.0
            && qmax[0] <= 255.0
            && qmax[1] <= 255.0
            && qmax[2] <= 255.0
        {
            for axis in 0..3 {
                if qmin[axis] < self.min_f[axis] {
                    self.min_f[axis] = qmin[axis];
                }
                if qmax[axis] > self.max_f[axis] {
                    self.max_f[axis] = qmax[axis];
                }
            }
        } else {
            self.include_vertices_slow(quad);
        }
    }

    #[cold]
    fn include_vertices_slow(&mut self, quad: &[super::TerrainVertex; 4]) {
        for v in quad {
            for (axis, &coord) in v.pos.iter().enumerate() {
                if (0.0..=255.0).contains(&coord) {
                    if coord < self.min_f[axis] {
                        self.min_f[axis] = coord;
                    }
                    if coord > self.max_f[axis] {
                        self.max_f[axis] = coord;
                    }
                } else {
                    self.unbounded = true;
                    if 0.0 < self.min_f[axis] {
                        self.min_f[axis] = 0.0;
                    }
                    if 16.0 > self.max_f[axis] {
                        self.max_f[axis] = 16.0;
                    }
                }
            }
        }
    }

    /// Expands the bounding box from a compact 24-byte `packed` record if not spilled (`FULL`).
    pub fn include_packed_record(&mut self, words: &[u32; 6]) -> bool {
        if words[5] & super::packed::FULL != 0 {
            return false;
        }
        if words[5] & super::packed::RECT != 0 {
            let axis = ((words[5] >> 20) & 3) as usize;
            if axis >= 3 {
                return false;
            }
            let plane = (words[1] & 511) as f32 / 16.0;
            let lo_u = ((words[1] >> 9) & 511) as f32 / 16.0;
            let hi_u = (((words[1] >> 9) & 511) + ((words[1] >> 27) & 15) + 1) as f32 / 16.0;
            let lo_w = ((words[1] >> 18) & 511) as f32 / 16.0;
            let hi_w = (((words[1] >> 18) & 511) + ((words[5] >> 16) & 15) + 1) as f32 / 16.0;
            let mut lo = [0.0f32; 3];
            let mut hi = [0.0f32; 3];
            lo[axis] = plane;
            hi[axis] = plane;
            lo[(axis + 1) % 3] = lo_u;
            hi[(axis + 1) % 3] = hi_u;
            lo[(axis + 2) % 3] = lo_w;
            hi[(axis + 2) % 3] = hi_w;
            for a in 0..3 {
                if lo[a] < self.min_f[a] {
                    self.min_f[a] = lo[a];
                }
                if hi[a] > self.max_f[a] {
                    self.max_f[a] = hi[a];
                }
            }
            return true;
        }
        let orient = (words[5] >> 12) & 0x3_ffff;
        self.include_block(
            (orient & 15) as u8,
            ((orient >> 4) & 15) as u8,
            ((orient >> 8) & 15) as u8,
        );
        true
    }

    /// Converts into a [u8; 6] array (min_xyz, max_xyz).
    #[inline]
    pub fn build(self) -> [u8; 6] {
        if self.min_f[0] > self.max_f[0] {
            [0, 0, 0, 16, 16, 16]
        } else {
            let mut out = [0u8; 6];
            for axis in 0..3 {
                let lo = quantize_lo(self.min_f[axis]);
                let hi = quantize_hi(self.max_f[axis]).max(lo + 1);
                out[axis] = lo;
                out[axis + 3] = hi;
            }
            out
        }
    }
}

/// Shared partitioning loop preserving `Sides` bucket boundaries and optional per-quad
/// cutout splitting (`quad_cutout`), chunking homogeneous runs into <= `MAX_MESHLET_QUADS`.
fn partition_meshlets_into(
    sides: &Sides,
    quad_cutout: impl Fn(u32, bool) -> bool,
    mut build_range: impl FnMut(u32, u8) -> (u8, [u8; 6]),
    meshlets: &mut Vec<MeshletDesc>,
) {
    meshlets.clear();
    let total_quads = sides.quads();
    if total_quads == 0 {
        return;
    }

    let is_split = sides.is_split();
    let mut prev_end = 0u32;
    for part_idx in 0..14 {
        let (bucket, is_cutout) = sides_slot(sides.is_grouped(), part_idx);
        let end = sides.part_end(part_idx);
        if end <= prev_end {
            continue;
        }

        let plane_quant = quantize_plane(sides.bucket_plane(bucket));
        let mut run_start = prev_end;
        while run_start < end {
            let (run_cutout, run_end) = if is_split {
                (is_cutout, end)
            } else {
                let run_cutout = quad_cutout(run_start, is_cutout);
                let mut run_end = run_start + 1;
                while run_end < end && quad_cutout(run_end, is_cutout) == run_cutout {
                    run_end += 1;
                }
                (run_cutout, run_end)
            };

            let base_flags = if run_cutout {
                MeshletDesc::FLAG_CUTOUT
            } else {
                0
            };
            let mut offset = run_start;
            while offset < run_end {
                let count = (run_end - offset).min(MAX_MESHLET_QUADS as u32) as u8;
                let (extra_flags, sub_aabb) = build_range(offset, count);

                meshlets.push(MeshletDesc::new(
                    offset,
                    count,
                    bucket as u8,
                    base_flags | extra_flags,
                    plane_quant,
                    sub_aabb,
                ));
                offset += u32::from(count);
            }

            run_start = run_end;
        }

        prev_end = end;
    }
}

/// Partitions a section's quads into meshlets conforming to `Sides` bucket and part boundaries.
pub fn build_meshlets(
    sides: &Sides,
    quad_bounds: impl Fn(u32) -> (u8, u8, u8),
) -> Vec<MeshletDesc> {
    let mut meshlets = Vec::new();
    partition_meshlets_into(
        sides,
        |_q, default_cutout| default_cutout,
        |offset, count| {
            let mut aabb = SubAabbBuilder::default();
            for q in offset..(offset + u32::from(count)) {
                let (bx, by, bz) = quad_bounds(q);
                aabb.include_block(bx, by, bz);
            }
            (0, aabb.build())
        },
        &mut meshlets,
    );
    meshlets
}

/// Returns the 4 spilled `[u32; 6]` vertex words for quad `q` when `packed[q]` carries `FULL`.
fn spilled_quad_words(packed: &[[u32; 6]], q: u32) -> Option<&[[u32; 6]]> {
    let words = packed.get(q as usize)?;
    if words[5] & super::packed::FULL == 0 || words[0] == 0 {
        return None;
    }
    let spill = (q as usize).checked_add(words[0] as usize)?;
    let end = spill.checked_add(4)?;
    packed.get(spill..end)
}

/// Determines whether quad `q` requires cutout filtering (`PASS_CUTOUT`).
fn quad_is_cutout(
    q: u32,
    default_cutout: bool,
    solid: &[super::TerrainVertex],
    packed: &[[u32; 6]],
) -> bool {
    if let Some(v) = solid.get((q as usize).saturating_mul(4)) {
        return (v.layer & super::OPAQUE_LAYER) == 0;
    }
    if let Some(words) = packed.get(q as usize)
        && words[5] & super::packed::FULL == 0
    {
        return ((words[3] & 0xFFFF) as u16 & super::OPAQUE_LAYER) == 0;
    }
    if let Some(raw_quad) = spilled_quad_words(packed, q) {
        let v: &super::TerrainVertex = bytemuck::cast_ref(&raw_quad[0]);
        return (v.layer & super::OPAQUE_LAYER) == 0;
    }
    default_cutout
}

/// Includes quad `q`'s bounds from unpacked `solid` vertices first (staying agnostic to packed
/// sub-block encodings) and falls back to `packed` records or spilled `FULL` words when `solid` is empty.
fn include_section_quad(
    q: u32,
    solid: &[super::TerrainVertex],
    packed: &[[u32; 6]],
    aabb: &mut SubAabbBuilder,
) -> u8 {
    let packed_record = packed.get(q as usize);
    let extra_flags = if packed_record.is_none_or(|w| w[5] & super::packed::FULL != 0) {
        MeshletDesc::FLAG_FULL_VERTICES
    } else {
        0
    };
    if let Some(base) = (q as usize).checked_mul(4)
        && let Some(verts) = solid.get(base..(base + 4))
        && let Ok(quad) = <&[super::TerrainVertex; 4]>::try_from(verts)
    {
        aabb.include_vertices(quad);
        return extra_flags;
    }
    if let Some(words) = packed_record
        && aabb.include_packed_record(words)
    {
        return 0;
    }
    if let Some(raw_quad) = spilled_quad_words(packed, q) {
        let quad: [super::TerrainVertex; 4] = std::array::from_fn(|i| bytemuck::cast(raw_quad[i]));
        aabb.include_vertices(&quad);
    }
    MeshletDesc::FLAG_FULL_VERTICES
}

/// Extracts sub-section meshlets directly from a section's `Sides`, unpacked `solid` vertices,
/// and optional compact 24-byte `packed` records (`mesher/packed.rs`) into `out`.
///
/// Guarantees every emitted meshlet descriptor is homogeneous in `FLAG_CUTOUT`: even when given an
/// unsorted mesh (`Sides::unsorted`), contiguous opaque and cutout runs are split into separate
/// descriptors so `ts_terrain` pass filtering matches per-quad `opaque_quad`.
pub fn build_section_meshlets_into(
    sides: &Sides,
    solid: &[super::TerrainVertex],
    packed: &[[u32; 6]],
    out: &mut Vec<MeshletDesc>,
) {
    let _ = build_section_meshlets_with_bounds(sides, solid, packed, out);
}

/// Same as [`build_section_meshlets_into`], also returning the exact raw float `[min, max]`
/// extrema across `solid` when every quad in `sides` comes directly from `solid` and all
/// vertices lie within `[0.0, 255.0]`, letting `SectionMesh::sort_solid` reuse them instead
/// of re-scanning `solid` in `compute_bounds`.
pub(super) fn build_section_meshlets_with_bounds(
    sides: &Sides,
    solid: &[super::TerrainVertex],
    packed: &[[u32; 6]],
    out: &mut Vec<MeshletDesc>,
) -> Option<([f32; 3], [f32; 3])> {
    let total_quads = sides.quads() as usize;
    let (solid_quads, solid_rest) = solid.as_chunks::<4>();
    let has_all_solid =
        total_quads > 0 && solid_rest.is_empty() && solid_quads.len() == total_quads;
    let has_all_packed = packed.len() >= total_quads;
    let mut solid_min = [f32::INFINITY; 3];
    let mut solid_max = [f32::NEG_INFINITY; 3];
    let mut bounds_valid = has_all_solid;

    partition_meshlets_into(
        sides,
        |q, default_cutout| quad_is_cutout(q, default_cutout, solid, packed),
        |offset, count| {
            let mut aabb = SubAabbBuilder::default();
            let start = offset as usize;
            let end = start + usize::from(count);
            let mut extra_flags = if end <= solid_quads.len() {
                for quad in &solid_quads[start..end] {
                    aabb.include_vertices(quad);
                }
                if has_all_packed {
                    if packed[start..end]
                        .iter()
                        .any(|w| w[5] & super::packed::FULL != 0)
                    {
                        MeshletDesc::FLAG_FULL_VERTICES
                    } else {
                        0
                    }
                } else if packed.is_empty()
                    || (start..end).any(|q| {
                        packed
                            .get(q)
                            .is_none_or(|w| w[5] & super::packed::FULL != 0)
                    })
                {
                    MeshletDesc::FLAG_FULL_VERTICES
                } else {
                    0
                }
            } else {
                bounds_valid = false;
                let mut flags = 0u8;
                for q in offset..(offset + u32::from(count)) {
                    flags |= include_section_quad(q, solid, packed, &mut aabb);
                }
                flags
            };
            if aabb.unbounded {
                extra_flags |= MeshletDesc::FLAG_UNBOUNDED;
                bounds_valid = false;
            } else if bounds_valid {
                for axis in 0..3 {
                    if aabb.min_f[axis] < solid_min[axis] {
                        solid_min[axis] = aabb.min_f[axis];
                    }
                    if aabb.max_f[axis] > solid_max[axis] {
                        solid_max[axis] = aabb.max_f[axis];
                    }
                }
            }
            (extra_flags, aabb.build())
        },
        out,
    );

    if bounds_valid && solid_min[0] <= solid_max[0] {
        Some((solid_min, solid_max))
    } else {
        None
    }
}

/// Extracts sub-section meshlets directly from a section's `Sides`, unpacked `solid` vertices,
/// and optional compact 24-byte `packed` records (`mesher/packed.rs`).
pub fn build_section_meshlets(
    sides: &Sides,
    solid: &[super::TerrainVertex],
    packed: &[[u32; 6]],
) -> Vec<MeshletDesc> {
    let mut out = Vec::new();
    build_section_meshlets_into(sides, solid, packed, &mut out);
    out
}

/// Quantizes a float plane threshold [0.0..16.0] to a u8 in [0..255].
fn quantize_plane(plane: f32) -> u8 {
    crate::fast_round::round_f32_to_u8(plane.clamp(0.0, 16.0) * (255.0 / 16.0))
}

/// Slot mapping identical to mesher/sides.rs.
fn sides_slot(grouped: bool, n: usize) -> (usize, bool) {
    if grouped {
        (n % 7, n >= 7)
    } else {
        (n / 2, n % 2 == 1)
    }
}

#[cfg(test)]
mod tests;

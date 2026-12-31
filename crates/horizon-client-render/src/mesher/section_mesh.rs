// Section mesh sorting, bounding-box computation, and coplanar greedy face merging.

#[derive(Clone, Copy, PartialEq, Eq)]
struct GreedyMergeKey {
    layer: u16,
    light: u16,
    color: u32,
    tint: u32,
    uv_key: u8,
}

impl GreedyMergeKey {
    const EMPTY: Self = Self {
        layer: 0,
        light: 0,
        color: 0,
        tint: 0,
        uv_key: 0,
    };
}

#[derive(Clone, Copy)]
struct GreedyEntry {
    slice_id: u8,
    quad_idx: u32,
    u: u8,
    w: u8,
    key: GreedyMergeKey,
}

impl GreedyEntry {
    const EMPTY: Self = Self {
        slice_id: 0,
        quad_idx: 0,
        u: 0,
        w: 0,
        key: GreedyMergeKey::EMPTY,
    };
}

#[derive(Clone, Copy)]
struct GreedyPair {
    rep: u32,
    partner: u32,
    u_axis: u8,
    w_axis: u8,
    u: u8,
    w: u8,
    width: u8,
    height: u8,
}

/// A mesh worker's reusable buffers for `SectionMesh::greedy_merge_solid_inner`.
struct GreedyScratch {
    entries: Vec<GreedyEntry>,
    ordered: Vec<GreedyEntry>,
    keep: Vec<bool>,
    dims: Vec<[u8; 2]>,
    pairs: Vec<GreedyPair>,
}

thread_local! {
    static GREEDY_SCRATCH: std::cell::RefCell<GreedyScratch> = const {
        std::cell::RefCell::new(GreedyScratch {
            entries: Vec::new(),
            ordered: Vec::new(),
            keep: Vec::new(),
            dims: Vec::new(),
            pairs: Vec::new(),
        })
    };
}

impl SectionMesh {
    /// Record a sprite layer used by a quad. Opaque is a vertex-only flag and
    /// is removed here so the renderer can compare the actual atlas layer.
    pub fn note_sprite_layer(&mut self, layer: u16) {
        let layer = layer & !crate::mesher::OPAQUE_LAYER;
        if self.sprite_layers.last() == Some(&layer) {
            return;
        }
        if !self.sprite_layers.contains(&layer) {
            self.sprite_layers.push(layer);
        }
    }
    /// Finish the compact layer list after meshing has emitted all faces.
    pub fn finish_sprite_layers(&mut self) {
        self.sprite_layers.sort_unstable();
        self.sprite_layers.dedup();
    }

    /// Padding applied to mesh vertex bounds to prevent clipping at the frustum
    /// boundary when shader packs with vertex displacement (e.g. waving foliage, water) are active.
    pub const BOUNDS_PAD: f32 = 0.5;

    /// Retain geometry capacity after an upload, but none of its old contents.
    pub fn clear(&mut self) {
        self.solid.clear();
        self.solid_sources.clear();
        self.translucent.clear();
        self.translucent_sources.clear();
        self.solid_looks.clear();
        self.translucent_looks.clear();
        self.packed.clear();
        self.meshlets.clear();
        self.packed_far = false;
        self.narrow = false;
        self.narrow_sourced = false;
        self.narrow_looks.clear();
        self.translucent_packed.clear();
        self.solid_tints.clear();
        self.solid_greedy.clear();
        self.merge = false;
        self.block_entities.clear();
        self.lights.clear();
        self.sprite_layers.clear();
        self.sides = Sides::default();
        self.visibility = ALL_VISIBLE;
        self.bounds = None;
        self.keep = false;
        self.deferred = false;
    }
    pub(crate) fn capacity_bytes(&self) -> usize {
        self.solid.capacity() * std::mem::size_of::<TerrainVertex>()
            + self.translucent.capacity() * std::mem::size_of::<TerrainVertex>()
            + (self.solid_sources.capacity() + self.translucent_sources.capacity())
                * std::mem::size_of::<TerrainSource>()
            + (self.solid_looks.capacity()
                + self.translucent_looks.capacity()
                + self.narrow_looks.capacity())
                * std::mem::size_of::<QuadLook>()
            + (self.packed.capacity() + self.translucent_packed.capacity())
                * std::mem::size_of::<[u32; 6]>()
            + self.meshlets.capacity() * std::mem::size_of::<meshlet::MeshletDesc>()
            + self.solid_tints.capacity() * std::mem::size_of::<u32>()
            + self.solid_greedy.capacity() * std::mem::size_of::<[u8; 2]>()
            + self.block_entities.capacity() * std::mem::size_of::<([i32; 3], u32)>()
            + self.lights.capacity() * std::mem::size_of::<([i32; 3], u32)>()
            + self.sprite_layers.capacity() * std::mem::size_of::<u16>()
    }
    /// Sorts the solid quads by the side they face, for the renderer to
    /// leave out those facing away from the eye (`sides`).
    /// Then lays them out compactly (`packed`) while the renderer reads that.
    pub fn sort_solid(&mut self) {
        self.sort_solid_for_frame(!self.solid_looks.is_empty());
    }
    /// Only the raster passes use the look palette. A ray scene takes its looks
    /// directly from `solid_looks` and needs no room for them on the arena page.
    pub(crate) fn sort_solid_for_frame(&mut self, raster_looks: bool) {
        self.solid_greedy.clear();
        if (self.merge || greedy_meshing()) && packed::packing() && packed::greedy_decodable() {
            // A pack here leaves solid terrain to Horizon. Block layer routing has
            // already used the sources, and merged faces have no single owner.
            if narrow::sourcing() {
                self.solid_sources.clear();
            }
            // Keep the same merged faces a pack's vertex and material stages saw before
            // narrow records could carry their separate shading inputs.
            self.greedy_merge_solid_inner(narrow::narrowing() && !raster_looks);
        }
        let quads = self.solid.len() / 4;
        // Quads past the last block's have none; the sort needs one a quad.
        if !self.solid_sources.is_empty() {
            self.solid_sources.resize(quads, TerrainSource::default());
        }
        if !self.solid_tints.is_empty() {
            self.solid_tints.resize(quads, packed::UNKNOWN_TINT);
        }
        self.sides = sides::sort_sourced(
            &mut self.solid,
            &mut self.solid_tints,
            &mut self.solid_sources,
            &mut self.solid_looks,
            &mut self.solid_greedy,
        );
        self.packed.clear();
        self.packed_far = false;
        self.narrow = false;
        self.narrow_sourced = false;
        self.narrow_looks.clear();
        if packed::packing() && quads > 0 && self.solid_tints.len() == quads {
            packed::layout_into_with_greedy(
                &self.solid,
                &self.solid_tints,
                &self.solid_greedy,
                &mut self.packed,
            );
        }
        self.solid_tints.clear();
        self.solid_greedy.clear();
        self.meshlets.clear();
        let solid_bounds = if meshlet::packing_meshlets() && quads > 0 {
            meshlet::build_section_meshlets_with_bounds(
                &self.sides,
                &self.solid,
                &self.packed,
                &mut self.meshlets,
            )
        } else {
            None
        };
        self.bounds = match solid_bounds {
            Some((min, max)) => Some(self.finish_bounds(min, max)),
            None => self.compute_bounds(),
        };
        // After the meshlets, which read the 24-byte records.
        if narrow::narrowing() && !self.packed.is_empty() {
            let sources = if narrow::sourcing() {
                &self.solid_sources[..]
            } else {
                &[]
            };
            self.narrow = if sources.is_empty() && raster_looks {
                narrow::with_looks(
                    &mut self.packed,
                    quads,
                    &self.solid_looks,
                    &mut self.narrow_looks,
                )
            } else {
                narrow::narrow(&mut self.packed, quads, sources)
            };
            self.narrow_sourced = self.narrow && !sources.is_empty();
        }
        self.translucent_packed.clear();
        if narrow::narrowing() {
            fluid_records::pack_sourced(
                &self.translucent,
                &self.translucent_sources,
                &mut self.translucent_packed,
            );
        }
    }

    /// Finishes section bounds by folding `translucent` vertices and `BOUNDS_PAD`
    /// onto precomputed solid vertex extrema.
    fn finish_bounds(&self, min: [f32; 3], max: [f32; 3]) -> [glam::Vec3; 2] {
        let mut min = glam::Vec3::from(min);
        let mut max = glam::Vec3::from(max);
        for v in &self.translucent {
            let p = glam::Vec3::from(v.pos);
            min = min.min(p);
            max = max.max(p);
        }
        let pad = glam::Vec3::splat(Self::BOUNDS_PAD);
        [min - pad, max + pad]
    }

    /// Sorts the solid quads by the side they face for far-terrain (LOD) tiles,
    /// without building near-section compact records or sub-section meshlets:
    /// `Renderer::upload_lod` never registers LOD tiles in the mesh-shader
    /// section store, and `lod::packed::lay_out` lays out the far-terrain
    /// compact layout immediately after.
    pub fn sort_solid_for_lod(&mut self) {
        self.solid_tints.clear();
        self.solid_greedy.clear();
        self.sides = sides::sort_sourced(
            &mut self.solid,
            &mut self.solid_tints,
            &mut self.solid_sources,
            &mut self.solid_looks,
            &mut self.solid_greedy,
        );
        self.bounds = self.compute_bounds();
        self.packed.clear();
        self.meshlets.clear();
        self.packed_far = false;
        self.narrow = false;
        self.narrow_sourced = false;
        self.narrow_looks.clear();
        self.translucent_packed.clear();
    }

    /// Merges coplanar opaque unit-cube faces into maximal rectangles within each
    /// `(axis * 2 + dir, plane)` slice when they share identical layer, light, color,
    /// tint and UV orientation. Coplanar overlay pairs (such as biome-tinted grass block
    /// sides) are detected via stack bitsets and kept 1x1 so depth interpolation stays
    /// bit-identical and never z-fights.
    pub fn greedy_merge_solid(&mut self) {
        self.greedy_merge_solid_inner(false);
    }

    /// Merges coplanar opaque unit-cube faces into maximal rectangles within each
    /// `(axis * 2 + dir, plane)` slice.
    ///
    /// When `narrow_mode` is `false`, every rectangle of area `>= 2` is merged (wide
    /// 24-byte `packed` records always save `24 * (area - 1)` bytes).
    ///
    /// When `narrow_mode` is `true`, each `RECT | GREEDY` quad spills to a 12-byte
    /// indirect pointer plus a 24-byte wide record (36 bytes), whereas an unmerged
    /// cube face takes 12 bytes direct:
    /// - `area >= 3` is always committed: `area == 3` is byte-neutral in narrow
    ///   (`3 * 12 = 36` B, 2 fewer quads) and saves 48 B in wide fallback; `area >= 4`
    ///   strictly shrinks both layouts (subject to `narrow::narrow_with`'s 4-slot
    ///   section alignment padding).
    /// - `area == 2` costs +12 B in narrow (`24 -> 36` B) but saves 24 B in wide
    ///   (`48 -> 24` B). Candidate pairs are deferred in `GREEDY_SCRATCH.pairs`
    ///   (retiring only the starting cell so adjacent `area >= 3` strips stay intact).
    ///   Comparing narrow with pairs unmerged (`12 * (u_cube + 2 * n_pairs) + 36 *
    ///   (u_noncube + merged_3plus) + P`) against wide with pairs merged (`24 *
    ///   (u_cube + u_noncube + n_pairs + merged_3plus)`), the `24 * n_pairs` term
    ///   cancels out: wide beats narrow whenever `u_cube <= u_noncube + merged_3plus
    ///   + palette_margin`, in which case disjoint pairs are committed too.
    fn greedy_merge_solid_inner(&mut self, narrow_mode: bool) {
        // Approximate narrow palette + 4-slot section alignment overhead (~6 slots = 144 B = 12 cube faces).
        const NARROW_PALETTE_MARGIN: usize = 12;

        let quads_len = self.solid.len() / 4;
        if quads_len < 2 || !self.solid_sources.is_empty() {
            return;
        }
        let has_tints = !self.solid_tints.is_empty();
        if has_tints {
            self.solid_tints.resize(quads_len, packed::UNKNOWN_TINT);
        }
        let has_looks = !self.solid_looks.is_empty();
        if has_looks {
            self.solid_looks.resize(quads_len, QuadLook::default());
        }

        GREEDY_SCRATCH.with_borrow_mut(|scratch| {
            let GreedyScratch {
                entries,
                ordered,
                keep,
                dims,
                pairs,
            } = scratch;
            entries.clear();
            pairs.clear();

            // Single pass over solid quads:
            // 1. Decode unit-grid coplanar geometry once and mark any (slice_id, cell)
            //    occupied by more than one coplanar unit quad (including non-opaque
            //    overlay faces such as biome-tinted grass block sides) so overlay pairs
            //    stay bit-identical 1x1 and never z-fight with a merged base.
            // 2. When `narrow_mode` is set, count unit-cube faces whose color/tint can
            //    pack as 12-byte direct narrow records so the final narrow-vs-wide check
            //    distinguishes narrow sections from wide-fallback sections.
            // 3. Collect eligible opaque uniform-corner quads whose cell is not yet
            //    overlapped; entries overlapped by a later quad are filtered out in the
            //    counting/bucketing step below.
            let mut seen_once = [[0u64; 4]; 102];
            let mut has_overlap = [[0u64; 4]; 102];
            let mut cube_like_quads = 0usize;
            for (idx, q) in self.solid.as_chunks::<4>().0.iter().enumerate() {
                let mut p = [[0u32; 3]; 4];
                let mut ok = true;
                for (dst, v) in p.iter_mut().zip(q) {
                    for (c, &x) in dst.iter_mut().zip(&v.pos) {
                        if !(0.0..=16.0).contains(&x) {
                            ok = false;
                            break;
                        }
                        let n = x as u32;
                        if x.to_bits() != (n as f32).to_bits() {
                            ok = false;
                            break;
                        }
                        *c = n;
                    }
                    if !ok {
                        break;
                    }
                }
                if !ok {
                    continue;
                }
                let axis = if p[1][0] == p[0][0] && p[2][0] == p[0][0] && p[3][0] == p[0][0] {
                    0usize
                } else if p[1][1] == p[0][1] && p[2][1] == p[0][1] && p[3][1] == p[0][1] {
                    1usize
                } else if p[1][2] == p[0][2] && p[2][2] == p[0][2] && p[3][2] == p[0][2] {
                    2usize
                } else {
                    continue;
                };
                let (u_axis, w_axis) = ((axis + 1) % 3, (axis + 2) % 3);
                let lo_u = p[0][u_axis]
                    .min(p[1][u_axis])
                    .min(p[2][u_axis])
                    .min(p[3][u_axis]);
                let lo_w = p[0][w_axis]
                    .min(p[1][w_axis])
                    .min(p[2][w_axis])
                    .min(p[3][w_axis]);
                if lo_u > 15 || lo_w > 15 {
                    continue;
                }
                let mut steps = [0u32; 4];
                for (c, step) in steps.iter_mut().enumerate() {
                    let du = p[c][u_axis] - lo_u;
                    let dw = p[c][w_axis] - lo_w;
                    if (du | dw) > 1 {
                        ok = false;
                        break;
                    }
                    *step = (dw << 1) | (du ^ dw);
                }
                if !ok {
                    continue;
                }
                let start = steps[0];
                let dir = if steps[1] == ((start + 1) & 3)
                    && steps[2] == ((start + 2) & 3)
                    && steps[3] == ((start + 3) & 3)
                {
                    0u8
                } else if steps[1] == ((start + 3) & 3)
                    && steps[2] == ((start + 2) & 3)
                    && steps[3] == ((start + 1) & 3)
                {
                    1u8
                } else {
                    continue;
                };
                let tint = if has_tints {
                    let t = self.solid_tints[idx];
                    if t == packed::UNKNOWN_TINT {
                        t
                    } else {
                        t & packed::WHITE
                    }
                } else {
                    packed::UNKNOWN_TINT
                };
                if narrow_mode {
                    let a0 = q[0].color & 0xFF00_0000;
                    if (q[1].color & 0xFF00_0000) == a0
                        && (q[2].color & 0xFF00_0000) == a0
                        && (q[3].color & 0xFF00_0000) == a0
                    {
                        let rgb0 = q[0].color & 0x00FF_FFFF;
                        let r = rgb0 & 255;
                        let g = (rgb0 >> 8) & 255;
                        let b = (rgb0 >> 16) & 255;
                        if tint == packed::WHITE {
                            if r == g && r == b {
                                cube_like_quads += 1;
                            }
                        } else if tint != packed::UNKNOWN_TINT {
                            let tr = (tint >> 16) & 255;
                            let tg = (tint >> 8) & 255;
                            let tb = tint & 255;
                            if (r == 0 || tr > 0)
                                && (g == 0 || tg > 0)
                                && (b == 0 || tb > 0)
                                && (r * tg).abs_diff(g * tr) <= tr.max(tg)
                                && (r * tb).abs_diff(b * tr) <= tr.max(tb)
                            {
                                cube_like_quads += 1;
                            }
                        }
                    }
                }

                let plane = p[0][axis] as usize;
                let slice_id = (axis * 2 + usize::from(dir)) * 17 + plane;
                let cell = (lo_w as usize) * 16 + (lo_u as usize);
                let word = cell >> 6;
                let bit = 1u64 << (cell & 63);
                if (seen_once[slice_id][word] & bit) != 0 {
                    has_overlap[slice_id][word] |= bit;
                    continue;
                }
                seen_once[slice_id][word] |= bit;

                let layer = q[0].layer;
                if (layer & OPAQUE_LAYER) == 0 {
                    continue;
                }
                let light = q[0].light;
                let color = q[0].color;
                if q[1].layer != layer
                    || q[2].layer != layer
                    || q[3].layer != layer
                    || q[1].light != light
                    || q[2].light != light
                    || q[3].light != light
                    || q[1].color != color
                    || q[2].color != color
                    || q[3].color != color
                {
                    continue;
                }
                // `steps` is a cyclic permutation of 0..4: 0=(0,0), 1=(1,0), 2=(1,1), 3=(0,1).
                let mut corner_uv = [[0u16; 2]; 4];
                for c in 0..4 {
                    let u_val = q[c].uv[0];
                    let v_val = q[c].uv[1];
                    if (u_val != 0 && u_val != 32768) || (v_val != 0 && v_val != 32768) {
                        ok = false;
                        break;
                    }
                    corner_uv[steps[c] as usize] = [u_val, v_val];
                }
                if !ok {
                    continue;
                }
                let [c00, c10, c11, c01] = corner_uv;
                let unswapped = c00[0] == c01[0]
                    && c10[0] == c11[0]
                    && c00[0] != c10[0]
                    && c00[1] == c10[1]
                    && c01[1] == c11[1]
                    && c00[1] != c01[1];
                let swapped = c00[0] == c10[0]
                    && c01[0] == c11[0]
                    && c00[0] != c01[0]
                    && c00[1] == c01[1]
                    && c10[1] == c11[1]
                    && c00[1] != c10[1];
                if !unswapped && !swapped {
                    continue;
                }
                let uv_key = ((start as u8) << 4)
                    | (dir << 3)
                    | (u8::from(swapped) << 2)
                    | (u8::from(c00[0] != 0) << 1)
                    | u8::from(c00[1] != 0);
                entries.push(GreedyEntry {
                    slice_id: slice_id as u8,
                    quad_idx: idx as u32,
                    u: lo_u as u8,
                    w: lo_w as u8,
                    key: GreedyMergeKey {
                        layer,
                        light,
                        color,
                        tint,
                        uv_key,
                    },
                });
            }

            if entries.len() < 2 {
                return;
            }

            // O(n) 102-bucket counting scatter over slice_id in 0..102, dropping any
            // entry whose cell became overlapped by a later coplanar quad.
            let mut counts = [0usize; 102];
            for e in entries.iter() {
                let s = usize::from(e.slice_id);
                let cell = usize::from(e.w) * 16 + usize::from(e.u);
                if (has_overlap[s][cell >> 6] & (1u64 << (cell & 63))) == 0 {
                    counts[s] += 1;
                }
            }
            let mut offsets = [0usize; 102];
            let mut total = 0usize;
            for s in 0..102 {
                let c = counts[s];
                if c >= 2 {
                    offsets[s] = total;
                    total += c;
                }
            }
            if total == 0 {
                return;
            }
            ordered.clear();
            ordered.resize(total, GreedyEntry::EMPTY);
            let mut write_pos = offsets;
            for &e in entries.iter() {
                let s = usize::from(e.slice_id);
                if counts[s] < 2 {
                    continue;
                }
                let cell = usize::from(e.w) * 16 + usize::from(e.u);
                if (has_overlap[s][cell >> 6] & (1u64 << (cell & 63))) != 0 {
                    continue;
                }
                ordered[write_pos[s]] = e;
                write_pos[s] += 1;
            }

            let immediate_min = if narrow_mode { 3 } else { 2 };
            let mut any_merged = false;
            let mut merged_3plus = 0usize;
            let mut consumed_3plus = 0usize;

            for (slice_id, &count) in counts.iter().enumerate() {
                if count < 2 {
                    continue;
                }
                let start = offsets[slice_id];
                let bucket = &ordered[start..start + count];
                let dir6 = slice_id / 17;
                let axis = dir6 / 2;
                let (u_axis, w_axis) = ((axis + 1) % 3, (axis + 2) % 3);
                let mut grid = [u32::MAX; 256];
                let mut keys = [GreedyMergeKey::EMPTY; 256];
                for e in bucket {
                    let cell = usize::from(e.w) * 16 + usize::from(e.u);
                    grid[cell] = e.quad_idx;
                    keys[cell] = e.key;
                }
                for w in 0..16usize {
                    for u in 0..16usize {
                        let cell = w * 16 + u;
                        let rep = grid[cell];
                        if rep == u32::MAX {
                            continue;
                        }
                        let key = keys[cell];
                        let mut width = 1usize;
                        while u + width < 16 {
                            let c = w * 16 + u + width;
                            if grid[c] == u32::MAX || keys[c] != key {
                                break;
                            }
                            width += 1;
                        }
                        let mut height = 1usize;
                        'outer: while w + height < 16 {
                            for du in 0..width {
                                let c = (w + height) * 16 + u + du;
                                if grid[c] == u32::MAX || keys[c] != key {
                                    break 'outer;
                                }
                            }
                            height += 1;
                        }
                        let area = width * height;
                        if area >= immediate_min {
                            if !any_merged {
                                any_merged = true;
                                keep.clear();
                                keep.resize(quads_len, true);
                                dims.clear();
                                dims.resize(quads_len, [1u8; 2]);
                            }
                            merged_3plus += 1;
                            consumed_3plus += area;
                            let rep_idx = rep as usize;
                            dims[rep_idx] = [width as u8, height as u8];
                            let u_end = (u + width) as f32;
                            let w_end = (w + height) as f32;
                            let u_hi_orig = (u + 1) as f32;
                            let w_hi_orig = (w + 1) as f32;
                            for v in &mut self.solid[rep_idx * 4..rep_idx * 4 + 4] {
                                if v.pos[u_axis] == u_hi_orig {
                                    v.pos[u_axis] = u_end;
                                }
                                if v.pos[w_axis] == w_hi_orig {
                                    v.pos[w_axis] = w_end;
                                }
                            }
                            for dw in 0..height {
                                for du in 0..width {
                                    let c = (w + dw) * 16 + u + du;
                                    if du != 0 || dw != 0 {
                                        keep[grid[c] as usize] = false;
                                    }
                                    grid[c] = u32::MAX;
                                }
                            }
                        } else if narrow_mode && area == 2 {
                            // Defer 1x2 pairs and retire only the starting cell so an
                            // adjacent cell can still start an `area >= 3` strip.
                            let partner_cell = if width == 2 { cell + 1 } else { cell + 16 };
                            pairs.push(GreedyPair {
                                rep,
                                partner: grid[partner_cell],
                                u_axis: u_axis as u8,
                                w_axis: w_axis as u8,
                                u: u as u8,
                                w: w as u8,
                                width: width as u8,
                                height: height as u8,
                            });
                            grid[cell] = u32::MAX;
                        } else {
                            grid[cell] = u32::MAX;
                        }
                    }
                }
            }

            if narrow_mode && !pairs.is_empty() {
                let valid_pairs = if any_merged {
                    pairs
                        .iter()
                        .filter(|p| {
                            let r = p.rep as usize;
                            let q = p.partner as usize;
                            keep[r] && keep[q] && dims[r] == [1, 1] && dims[q] == [1, 1]
                        })
                        .count()
                } else {
                    pairs.len()
                };
                let non_cube = quads_len.saturating_sub(cube_like_quads);
                let unmerged_cube = cube_like_quads
                    .saturating_sub(consumed_3plus)
                    .saturating_sub(valid_pairs * 2);
                if valid_pairs > 0
                    && unmerged_cube <= non_cube + merged_3plus + NARROW_PALETTE_MARGIN
                {
                    if !any_merged {
                        any_merged = true;
                        keep.clear();
                        keep.resize(quads_len, true);
                        dims.clear();
                        dims.resize(quads_len, [1u8; 2]);
                    }
                    for p in pairs.iter() {
                        let r = p.rep as usize;
                        let q = p.partner as usize;
                        if !keep[r] || !keep[q] || dims[r] != [1, 1] || dims[q] != [1, 1] {
                            continue;
                        }
                        dims[r] = [p.width, p.height];
                        keep[q] = false;
                        let u_end = (usize::from(p.u) + usize::from(p.width)) as f32;
                        let w_end = (usize::from(p.w) + usize::from(p.height)) as f32;
                        let u_hi_orig = (usize::from(p.u) + 1) as f32;
                        let w_hi_orig = (usize::from(p.w) + 1) as f32;
                        let ua = usize::from(p.u_axis);
                        let wa = usize::from(p.w_axis);
                        for v in &mut self.solid[r * 4..r * 4 + 4] {
                            if v.pos[ua] == u_hi_orig {
                                v.pos[ua] = u_end;
                            }
                            if v.pos[wa] == w_hi_orig {
                                v.pos[wa] = w_end;
                            }
                        }
                    }
                }
            }

            if !any_merged {
                return;
            }

            let mut write = 0usize;
            for read in 0..quads_len {
                if !keep[read] {
                    continue;
                }
                if write != read {
                    self.solid.copy_within(read * 4..read * 4 + 4, write * 4);
                    if has_tints {
                        self.solid_tints[write] = self.solid_tints[read];
                    }
                    if has_looks {
                        self.solid_looks[write] = self.solid_looks[read];
                    }
                }
                if has_looks && dims[read] != [1, 1] {
                    self.solid_looks[write].0[0] &= 0x3fff_ffff;
                }
                dims[write] = dims[read];
                write += 1;
            }
            self.solid.truncate(write * 4);
            if has_tints {
                self.solid_tints.truncate(write);
            }
            if has_looks {
                self.solid_looks.truncate(write);
            }
            self.solid_greedy.clear();
            self.solid_greedy.extend_from_slice(&dims[..write]);
        });
    }

    /// Every face emitted since `start` belongs to this block, including multipart,
    /// connected-texture pieces, overlays and duplicated/back-facing fluid faces.
    fn mark_owners(&mut self, start: [usize; 2], cell: [i32; 3]) {
        for (vertices, looks, first) in [
            (&self.solid, &mut self.solid_looks, start[0]),
            (&self.translucent, &mut self.translucent_looks, start[1]),
        ] {
            if vertices.len() == first || looks.len() * 4 != vertices.len() {
                continue;
            }
            let quads = vertices[first..].as_chunks::<4>().0;
            for (look, quad) in looks[first / 4..].iter_mut().zip(quads) {
                look.0[0] = (look.0[0] & 0x3fff_ffff) | QuadLook::owner_tag(quad, cell) << 30;
            }
        }
    }

    /// Record the state and source cell for the translated shader layout.
    fn record_source(&mut self, start: [usize; 2], source: TerrainSource) {
        for (vertices, sources, start) in [
            (&self.solid, &mut self.solid_sources, start[0]),
            (&self.translucent, &mut self.translucent_sources, start[1]),
        ] {
            if vertices.len() > start {
                sources.resize(start / 4, TerrainSource::default());
                sources.resize(vertices.len() / 4, source);
            }
        }
    }

    /// Computes the tight axis-aligned bounding box [min, max] of actual terrain geometry vertices.
    pub fn compute_bounds(&self) -> Option<[glam::Vec3; 2]> {
        if self.solid.is_empty() && self.translucent.is_empty() {
            return None;
        }
        // Four lanes at once: `Vec3`'s three scalar comparisons a vertex were 4 % of meshing.
        let mut min = glam::Vec3A::splat(f32::INFINITY);
        let mut max = glam::Vec3A::splat(f32::NEG_INFINITY);
        for v in self.solid.iter().chain(&self.translucent) {
            let p = glam::Vec3A::from_array(v.pos);
            min = min.min(p);
            max = max.max(p);
        }
        let pad = glam::Vec3::splat(Self::BOUNDS_PAD);
        Some([glam::Vec3::from(min) - pad, glam::Vec3::from(max) + pad])
    }
}

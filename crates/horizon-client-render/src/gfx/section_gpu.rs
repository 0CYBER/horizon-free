//! Resident section GPU metadata, draw lists, fade/shrink tracking, and block-entity section culling.

use super::*;

/// Sentinel `index_page` in `draw_pages` for translucent draws that bind the
/// shared sequential quad index buffer `self.indices` directly (order-independent
/// transparency and flat `Centers::Coplanar` sections): vertices still come from
/// `translucent_arena`, with zero per-section `sorted_indices` VRAM allocation,
/// CPU upload, or `sorted_indices` page switches.
pub(super) const UNSORTED_TRANSLUCENT_INDEX: u32 = u32::MAX;

/// Whether a section with `translucent` quads needs a dedicated slice in
/// `sorted_indices`: coplanar horizontal sections draw in exact order directly
/// through `UNSORTED_TRANSLUCENT_INDEX` (`self.indices`).
#[inline]
pub(super) fn needs_sorted_indices(translucent: u32, sort: &translucency::SortState) -> bool {
    translucent > 0 && !sort.is_coplanar()
}

/// Quads of `Renderer::shared_quads`: a flat water plane is 256 faces, seen from both sides.
pub(super) const SHARED_QUADS: u32 = 1024;

/// Puts a copy of the first `SHARED_QUADS` quads' indices in `arena`, the sorted indices,
/// unless `shared` already names one: coplanar sections draw them from the page sorted
/// sections bind, so that the two kinds share a multi-draw instead of each ending the
/// other's. Without room they draw through `indices`, as longer ones do.
pub(super) fn share_quads(
    shared: &mut Option<(u32, u64)>,
    arena: &mut arena::Arena,
    uploads: &mut upload::Uploads,
    device: &wgpu::Device,
    encoder: &mut wgpu::CommandEncoder,
) {
    if shared.is_some() {
        return;
    }
    *shared = arena.alloc(device, encoder, u64::from(SHARED_QUADS) * 6);
    if let Some((page, start)) = *shared {
        let indices = rt::query::quad_index_data(SHARED_QUADS);
        uploads.buffer(
            encoder,
            arena.buffer(page),
            start * 4,
            bytemuck::cast_slice(&indices),
        );
    }
}

/// The index page and first index a section of `quads` translucent quads with no sorted
/// indices of its own (or, under OIT, any) draws through: `shared`'s where it holds them.
pub(super) fn unsorted_indices(quads: u32, shared: Option<(u32, u64)>) -> (u32, u32) {
    match shared {
        Some((page, start)) if quads <= SHARED_QUADS => (page, start as u32),
        _ => (UNSORTED_TRANSLUCENT_INDEX, 0),
    }
}

/// The world's section lists and the arena pages they draw from, borrowed apart from the rest
/// of the renderer: a shader pack's shadow passes draw the light's lists through them.
#[derive(Clone, Copy)]
pub struct SectionLists<'a> {
    pub(super) draws: &'a [[u32; 5]],
    pub(super) pages: &'a [(u32, Option<u32>)],
    pub(super) arena: &'a arena::Arena,
    pub(super) translucent_arena: Option<&'a arena::Arena>,
    pub(super) sorted_indices: &'a arena::Arena,
    /// The quad indices.
    pub indices: &'a wgpu::Buffer,
    /// The flat draws' lists, where they are made.
    pub flat: Option<&'a flat::Flat>,
    pub(super) multi_draw: bool,
    /// The pages' quad looks, bound beside them while the pack's pipelines take them.
    pub(super) looks: Option<&'a looks::LookGroups>,
}

impl<'a> SectionLists<'a> {
    /// `Renderer::draw_sections_from`.
    pub(crate) fn draw(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        indirect: &wgpu::Buffer,
        base: u32,
        first: u32,
        count: u32,
        pulled: bool,
    ) {
        self.draw_paged(pass, indirect, base, first, count, pulled, &|_, _| {});
    }
    /// `draw`, calling `paged` with each run's arena page before drawing it: a shader pack's
    /// flat program binds that page's vertices for reading there, as it does before each of
    /// `flat::Flat::draw_with`'s calls.
    pub(crate) fn draw_paged(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        indirect: &wgpu::Buffer,
        base: u32,
        first: u32,
        count: u32,
        pulled: bool,
        paged: &dyn Fn(&mut wgpu::RenderPass<'_>, u32),
    ) {
        let (draws, pages) = (self.draws, self.pages);
        let (mut i, end) = (first as usize, (first + count) as usize);
        while i < end {
            let (page, index_page) = pages[i];
            let run = pages[i..end]
                .iter()
                .take_while(|&&p| p == (page, index_page))
                .count();
            // Translucent draws, and only they, have sorted (or OIT-unsorted) index tags;
            // split, their large pages are bound up to their last range in use (`Arena::binding`).
            let (vertices, indices) = match (self.translucent_arena, index_page) {
                (Some(arena), Some(UNSORTED_TRANSLUCENT_INDEX)) => {
                    (arena.binding(page), self.indices.slice(..))
                }
                (Some(arena), Some(p)) => (arena.binding(page), self.sorted_indices.binding(p)),
                (None, Some(UNSORTED_TRANSLUCENT_INDEX)) => {
                    (self.arena.buffer(page).slice(..), self.indices.slice(..))
                }
                (_, p) => (
                    self.arena.buffer(page).slice(..),
                    p.map_or(self.indices, |p| self.sorted_indices.buffer(p))
                        .slice(..),
                ),
            };
            pass.set_vertex_buffer(0, vertices);
            if let Some(looks) = self.looks {
                let translucent = self.translucent_arena.is_some() && index_page.is_some();
                pass.set_bind_group(looks::GROUP, looks.page(page, translucent), &[]);
            }
            // The page's group, of the arena the draw's quads are in.
            let key = if index_page.is_some() && self.translucent_arena.is_some() {
                page + flat::TRANSLUCENT_KEYS
            } else {
                page
            };
            if pulled && let Some(group) = self.flat.and_then(|f| f.page_group(key)) {
                pass.set_bind_group(1, group, &[]);
            }
            paged(pass, page);
            pass.set_index_buffer(indices, wgpu::IndexFormat::Uint32);
            if self.multi_draw {
                let offset = indirect_offset(i, base);
                pass.multi_draw_indexed_indirect(indirect, offset, run as u32);
            } else {
                for d in &draws[i..i + run] {
                    pass.draw_indexed(d[2]..d[2] + d[0], d[3] as i32, d[4]..d[4] + 1);
                }
            }
            i += run;
        }
        if pages[first as usize..end]
            .iter()
            .any(|(_, sorted)| sorted.is_some_and(|p| p != UNSORTED_TRANSLUCENT_INDEX))
        {
            pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
        }
    }
    /// `flat_vertices` of these arenas.
    pub(crate) fn flat_vertices(&self) -> impl Fn(u32) -> wgpu::BufferSlice<'a> + Copy {
        flat_vertices(self.arena, self.translucent_arena)
    }
}

/// A new value for `Renderer::block_entity_revision`.
pub(super) fn next_block_entity_revision() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct StaticEntityUniform {
    pub(super) camera_block: [i32; 4],
    pub(super) camera_fraction: [f32; 4],
}
pub(super) struct GpuStaticEntitySection {
    pub(super) buffer: wgpu::Buffer,
    pub(super) origin_buffer: wgpu::Buffer,
    pub(super) origin: Option<[i32; 3]>,
    pub(super) capacity: u64,
    pub(super) revision: u64,
    pub(super) vertices: u32,
    pub(super) blended: bool,
}
pub(super) const STATIC_ENTITY_POOL_MAX_BYTES: u64 = 16 << 20;
pub(super) const STATIC_ENTITY_POOL_MAX_ORIGINS: usize = 256;
#[derive(Default)]
pub(super) struct StaticEntityBufferPool {
    pub(super) vertices: Vec<(u64, wgpu::Buffer)>,
    pub(super) origins: Vec<wgpu::Buffer>,
    pub(super) pooled_vertex_bytes: u64,
}
impl StaticEntityBufferPool {
    pub(super) fn take_vertex(&mut self, needed: u64) -> Option<(u64, wgpu::Buffer)> {
        let max_cap = needed.saturating_mul(4);
        let best = self
            .vertices
            .iter()
            .enumerate()
            .filter(|(_, (cap, _))| *cap >= needed && *cap <= max_cap)
            .min_by_key(|(_, (cap, _))| *cap)
            .map(|(idx, _)| idx)?;
        let (cap, buffer) = self.vertices.swap_remove(best);
        let bytes = cap.saturating_mul(std::mem::size_of::<Vertex>() as u64);
        self.pooled_vertex_bytes = self.pooled_vertex_bytes.saturating_sub(bytes);
        Some((cap, buffer))
    }
    pub(super) fn put_vertex(&mut self, capacity: u64, buffer: wgpu::Buffer) {
        let bytes = capacity.saturating_mul(std::mem::size_of::<Vertex>() as u64);
        if self.pooled_vertex_bytes.saturating_add(bytes) <= STATIC_ENTITY_POOL_MAX_BYTES {
            self.pooled_vertex_bytes += bytes;
            self.vertices.push((capacity, buffer));
        }
    }
    pub(super) fn take_origin(&mut self) -> Option<wgpu::Buffer> {
        self.origins.pop()
    }
    pub(super) fn put_origin(&mut self, buffer: wgpu::Buffer) {
        if self.origins.len() < STATIC_ENTITY_POOL_MAX_ORIGINS {
            self.origins.push(buffer);
        }
    }
    pub(super) fn clear(&mut self) {
        self.vertices.clear();
        self.origins.clear();
        self.pooled_vertex_bytes = 0;
    }
    pub(super) fn shrink_to_fit(&mut self) {
        self.vertices.shrink_to_fit();
        self.origins.shrink_to_fit();
    }
}
pub type SectionKey = (i32, i32, i32);
/// What `Renderer::section_columns` answers with.
pub struct SectionColumns {
    /// The camera's column.
    pub center: (i32, i32),
    /// The render distance in chunks.
    pub radius: i32,
    /// The columns with a mesh, and whether one of their sections was in view.
    pub meshed: crate::fast_hash::FxHashMap<(i32, i32), bool>,
}
/// What a section's mesh brings with it besides its quads (`Renderer::upload`): placed with
/// the mesh.
pub(super) struct MeshFacts<'a> {
    pub(super) visibility: u64,
    pub(super) block_entities: &'a [([i32; 3], u32)],
    pub(super) lights: &'a [([i32; 3], u32)],
    pub(super) bounds: Option<[glam::Vec3; 2]>,
    /// It has no quads at all: that is its mesh.
    pub(super) empty: bool,
    pub(super) deferred: bool,
}
impl<'a> MeshFacts<'a> {
    pub(super) fn of(mesh: &'a SectionMesh) -> Self {
        Self {
            visibility: mesh.visibility,
            block_entities: &mesh.block_entities,
            lights: &mesh.lights,
            bounds: mesh.bounds,
            empty: mesh.solid.is_empty() && mesh.translucent.is_empty(),
            deferred: mesh.deferred,
        }
    }
}
/// The water mirror's targets: the world as a camera mirrored about the water plane sees
/// it, at half or full resolution (`[reflection] scale`; the material stage's `reflection`).
pub(super) struct MirrorTarget {
    pub(super) size: [u32; 2],
    pub(super) color: wgpu::TextureView,
    pub(super) depth: wgpu::TextureView,
}
pub(super) struct SectionGpu {
    /// Arena page and first vertex of its solid quads, and after them its
    /// translucent quads unless those have an arena of their own; (0, 0),
    /// unused, when that leaves it no quads in `arena`.
    pub(super) page: u32,
    pub(super) start: u64,
    /// The page and first vertex of its translucent quads: in
    /// `translucent_arena` when there is one, else after the solid quads.
    /// Unused without translucent quads.
    pub(super) translucent_at: (u32, u64),
    pub(super) solid: u32,
    /// Slots its solid quads take in `arena`: four vertices each, or in the compact layout
    /// (`packed`, `mesher::packed`) a record each and the vertices of those without one.
    pub(super) solid_slots: u64,
    pub(super) packed: bool,
    /// Its records are a far tile's (`lod::packed`), not a section's: the two
    /// layouts are told apart by the base vertex its draws use.
    pub(super) packed_far: bool,
    /// Its records are the 12-byte ones (`mesher::narrow`), told apart the same way.
    pub(super) narrow: bool,
    /// Where the solid quads' buckets by facing side end (`mesher::Sides`).
    pub(super) sides: Sides,
    pub(super) translucent: u32,
    /// Arena slots of its translucent range: its vertices, or their records
    /// (`translucent_packed`).
    pub(super) translucent_slots: u64,
    pub(super) translucent_packed: bool,
    /// Whether any translucent quad in this section uses a sprite with alpha > 252
    /// (`> 0.99`, OIT's `OIT_FULLY_OPAQUE_ALPHA` threshold).
    pub(super) has_opaque_translucent: bool,
    pub(super) sort: translucency::SortState,
    pub(super) sorted_indices: Option<(u32, u64)>,
    /// Its id for flat draws (`flat::Flat::add`), when they are on.
    pub(super) flat_id: Option<u32>,
    /// Its record's id in GPU culling's table (`gpu_culling::Records`), while
    /// that is on and it has solid quads.
    pub(super) gpu_id: Option<u32>,
    /// Its record is `FADING` (GPU culling on): the CPU draws its solid quads
    /// while its instance carries a fade (`drawn_faded`), and GPU culling's
    /// pass leaves it out.
    pub(super) gpu_fading: bool,
    /// First upload in this column's lifetime, also kept by key for empty
    /// sections and remeshes. Visible draws already have the resident slot.
    pub(super) uploaded: Option<Instant>,
    /// When it came in over the far terrain it replaces (drawn whole at once,
    /// `fade`): a section new where far tiles are drawn, which skips vanilla's
    /// fade-in. Meshed again, it stays as it was.
    pub(super) fading: Option<std::time::Instant>,
    /// When it began to fade out, its column gone over far terrain that
    /// stays behind it (`Renderer::leave_section`); released once it has.
    pub(super) leaving: Option<std::time::Instant>,
    /// Animated sprite layers present in this section.
    pub(super) animated_layers: Box<[u16]>,
    /// Its solid then its translucent quads' looks, one a quad, when it was uploaded while the
    /// ray scene keeps them (`Renderer::ray_looks`): the scene writes them with a part's BLAS.
    /// Replaced only by its next mesh.
    pub(super) ray_looks: [Box<[crate::mesher::QuadLook]>; 2],
}
/// Extracts the animated sprite layers present in a section mesh. Meshing
/// records the distinct layers, so uploading does not rescan every vertex.
pub(crate) fn collect_animated_layers(
    mesh: &SectionMesh,
    is_animated: impl Fn(u16) -> bool,
) -> Box<[u16]> {
    mesh.sprite_layers
        .iter()
        .copied()
        .filter(|&layer| is_animated(layer))
        .collect()
}

impl SectionGpu {
    /// Its fade code this frame: 0, drawn whole, or `lod::HELD` (whole, in
    /// front of far terrain) while it leaves (`leaving`) or its column has left
    /// the render distance and far terrain is coming in under it (`retiring`).
    /// A near section never dithers over far terrain: the holes of its pattern
    /// showed its own inside (cave walls, the stone under the grass), nearer
    /// than the tile behind, an x-ray of each column coming in or going out.
    /// It comes in whole over the tile it replaces, which stays behind it until
    /// `fading` is `lod::FADE` old, and leaves whole after as long.
    pub(super) fn fade(&self, retiring: bool) -> u32 {
        if self.leaving.is_some() || retiring {
            lod::HELD
        } else {
            0
        }
    }
    /// Its vertices in `arena`, and in `translucent_arena` when `split` (there
    /// is one): (page, first vertex, vertices) of each.
    pub(super) fn vertex_ranges(
        &self,
        split: bool,
    ) -> (Option<(u32, u64, u64)>, Option<(u32, u64, u64)>) {
        if !split {
            let vertices = self.solid_slots + self.translucent_slots;
            return (Some((self.page, self.start, vertices)), None);
        }
        let (page, start) = self.translucent_at;
        (
            (self.solid > 0).then_some((self.page, self.start, self.solid_slots)),
            (self.translucent > 0).then_some((page, start, self.translucent_slots)),
        )
    }
    /// The base vertex of its translucent draws: index `4 * q + corner` on from it is a
    /// corner of quad `q` (the quad indices, sorted or not), in vertices or in records
    /// (`fluid_records::RECORD_BASE`, three a slot).
    pub(super) fn translucent_base(&self) -> u32 {
        let start = self.translucent_at.1 as u32;
        if self.translucent_packed {
            crate::mesher::fluid_records::RECORD_BASE + 12 * start
        } else {
            start
        }
    }
    /// Whether GPU culling keeps a record of it at `key` while it is on (`gpu_id`):
    /// it has solid quads, in one of the level's `sections`, which the pass's
    /// tables span.
    pub(super) fn gpu_recorded(&self, key: SectionKey, sections: usize) -> bool {
        self.solid > 0 && (0..sections as i32).contains(&key.1)
    }
    /// The base vertex of its solid draws: quad `q`'s corners are `base + 4 * q` on (the
    /// quad indices). In a compact layout they name its record's slot past
    /// `PACKED_BASE`, or past `FAR_BASE` for a far tile's records, which is how
    /// terrain.wgsl's `section_corner` tells the two apart.
    pub(super) fn solid_base(&self) -> u32 {
        if !self.packed {
            return self.start as u32;
        }
        if self.narrow {
            let base = if self.packed_far {
                crate::lod::packed::FAR_NARROW_BASE
            } else {
                narrow::NARROW_BASE
            };
            return base + 8 * self.start as u32;
        }
        let base = if self.packed_far {
            crate::lod::packed::FAR_BASE
        } else {
            packed::PACKED_BASE
        };
        base + 4 * self.start as u32
    }
    /// GPU culling's record of it at `key`, its quads within `bounds`
    /// (`SectionMesh::bounds`) and in their buckets by facing side (`sides`),
    /// `FADING` while it fades (`gpu_fading`).
    pub(super) fn record(&self, key: SectionKey, bounds: Option<[Vec3; 2]>) -> gpu_culling::Record {
        let boxed = gpu_culling::rounded_box(bounds);
        gpu_culling::Record::new(
            key,
            self.page,
            u64::from(self.solid_base()),
            self.solid,
            boxed,
        )
        .facing(&self.sides)
        .fading(self.gpu_fading)
    }
    /// Whether GPU frames' walk lists it within the render distance
    /// (`Resident::walk`): its mark. Its translucent quads are the CPU's, or
    /// GPU culling can have no record of it, which holds whether GPU culling is
    /// on or not; or, while it is, its solid quads are the CPU's while it fades
    /// (`gpu_fading`).
    pub(super) fn listed(&self, key: SectionKey, sections: usize) -> bool {
        self.translucent > 0 || !self.gpu_recorded(key, sections) || self.gpu_fading
    }
    /// Whether GPU culling draws its solid quads in a GPU frame, `near`: its
    /// column within the render distance.
    pub(super) fn gpu_draws_solid(&self, near: bool) -> bool {
        near && self.gpu_id.is_some() && !self.gpu_fading
    }
    /// Whether frames draw it faded at `f.now`: its instance, as the instance
    /// loop makes it (`section_instance` with its `fade` and its vanilla
    /// visibility), is not a whole section's. As time goes on a fade only ends:
    /// once false, this stays false until the section is meshed again, leaves,
    /// is held (`lod_retiring`), or the chunk fade-in time changes.
    pub(super) fn drawn_faded(&self, key: SectionKey, f: FadeInputs<'_>) -> bool {
        let fade = self.fade(f.retiring.contains(&key));
        let visibility = section_visibility(f.uploaded.get(&key), f.fade_ms, f.now);
        section_instance([0.0; 3], fade, visibility)[3].to_bits()
            != section_instance([0.0; 3], 0, 1.0)[3].to_bits()
    }
    /// When its fade is over at the latest (`drawn_faded`): the end of
    /// vanilla's fade-in (its first upload and `f.fade_ms`; one coming in over
    /// far terrain is whole at once, `fade`). None while it leaves or is held,
    /// which ends only when it goes or is meshed again, and without a fade-in.
    pub(super) fn fade_end(&self, key: SectionKey, f: FadeInputs<'_>) -> Option<Instant> {
        if self.leaving.is_some() || f.retiring.contains(&key) {
            return None;
        }
        let vanilla = f.uploaded.get(&key).filter(|_| f.fade_ms > 0);
        vanilla.map(|&t| t + std::time::Duration::from_millis(f.fade_ms))
    }
}
/// Which of a mesh's ranges `move_off_page` moves: what it holds in the section
/// arena (`split`: its solid quads alone, `SectionGpu::vertex_ranges`), its
/// translucent quads in `translucent_arena`, or its sorted indices.
#[derive(Clone, Copy)]
pub(super) enum Part {
    Section { split: bool },
    Translucent,
    Indices,
}
impl Part {
    /// (page, first vertex or index, count), as the release paths free it.
    pub(super) fn of(self, s: &SectionGpu) -> Option<(u32, u64, u64)> {
        match self {
            Self::Section { split } => s.vertex_ranges(split).0,
            Self::Translucent => s.vertex_ranges(true).1,
            Self::Indices => s
                .sorted_indices
                .map(|(page, at)| (page, at, u64::from(s.translucent) * 6)),
        }
    }
    /// Points the mesh where its range moved.
    pub(super) fn set(self, s: &mut SectionGpu, to: (u32, u64)) {
        match self {
            Self::Section { split } => {
                (s.page, s.start) = to;
                if !split {
                    // Its translucent quads came along, after the solid ones.
                    s.translucent_at = (to.0, to.1 + s.solid_slots);
                }
            }
            Self::Translucent => s.translucent_at = to,
            Self::Indices => s.sorted_indices = Some(to),
        }
    }
}
/// Starts moving a page far larger than its ranges in use (`pick`:
/// `Arena::oversized` for `Renderer::shrink_translucent`'s large pages,
/// `Arena::settled_oversized` for `Renderer::compact_arena`'s section pages) into
/// a new page of the size they get (`Arena::open_page`): the page closes and
/// `move_off_page` empties it. None: no page to shrink. False, and nothing changes: no video memory for
/// the new page, or a range there without its mesh in `meshes`, which would keep
/// the page from ever emptying. `loose`: (page, length) of a range no mesh holds that
/// the caller moves itself (`Renderer::shared_quads`).
pub(super) fn begin_shrink<'a>(
    arena: &mut arena::Arena,
    device: &wgpu::Device,
    meshes: impl Iterator<Item = &'a mut SectionGpu>,
    part: Part,
    loose: Option<(u32, u64)>,
    pick: fn(&arena::Arena) -> Option<(u32, u64)>,
) -> Option<bool> {
    let (page, capacity) = pick(arena)?;
    let held: u64 = meshes
        .filter_map(|s| part.of(s).map(|(page, _, n)| (page, n)))
        .chain(loose)
        .filter(|r| r.0 == page)
        .map(|(_, n)| arena::Arena::span(n))
        .sum();
    debug_assert_eq!(held, arena.used(page), "a range in use without its mesh");
    if held != arena.used(page) || !arena.open_page(device, capacity) {
        return Some(false);
    }
    arena.close(page);
    Some(true)
}
/// GPU culling's flag (`SectionGpu::gpu_fading`) for its recorded section `s`
/// at `key`, decided at `f.now`: whether it draws faded (`drawn_faded`), and if
/// time ends that, its end waited for in `fades` (`fade_end`).
pub(super) fn decide_fade(
    s: &SectionGpu,
    key: SectionKey,
    fades: &mut gpu_culling::Fades,
    f: FadeInputs<'_>,
) -> bool {
    let fading = s.drawn_faded(key, f);
    if let Some(end) = s.fade_end(key, f).filter(|_| fading) {
        fades.push(end, key);
    }
    fading
}
/// GPU culling: the section at `key` began to fade out over far terrain
/// (`Renderer::leave_section`), or is held while far terrain comes in
/// (`Renderer::lod_retiring`). It draws faded until it goes or is meshed again,
/// so its record is flagged and the CPU draws it, with no end to wait for.
pub(super) fn hold_fading(
    sections: &mut resident::Resident<SectionGpu>,
    records: &mut gpu_culling::Records,
    key: SectionKey,
) {
    let Some(s) = sections.find_mut(key).filter(|s| !s.gpu_fading) else {
        return;
    };
    let Some(id) = s.gpu_id else {
        return;
    };
    s.gpu_fading = true;
    records.set_fading(id, true);
    sections.set_marked(key, true);
}
/// GPU culling switched off (`Renderer::set_gpu_culling`): no section keeps a
/// record or a flag, and those it flagged get back the walk marks they have
/// while it is off (`SectionGpu::listed`). `rows`: the level's sections.
pub(super) fn forget_records(sections: &mut resident::Resident<SectionGpu>, rows: usize) {
    let mut marks = Vec::new();
    for (key, s, _) in sections.iter_mut() {
        s.gpu_id = None;
        if std::mem::take(&mut s.gpu_fading) {
            marks.push((key, s.listed(key, rows)));
        }
    }
    for (key, marked) in marks {
        sections.set_marked(key, marked);
    }
}
/// GPU culling's fading sections brought up to `f.now`, before a frame's gate
/// and `prepare`: every recorded section anew when the flags were decided with
/// another chunk fade-in time (GPU culling just switched on, or Video Settings
/// changed it), else those whose fade was due to end, handed back to the GPU if
/// whole by then. A section's record (`FADING`) and its walk mark follow its
/// `gpu_fading`. `rows`: the level's sections.
pub(super) fn mark_fades(
    sections: &mut resident::Resident<SectionGpu>,
    records: &mut gpu_culling::Records,
    fades: &mut gpu_culling::Fades,
    rows: usize,
    f: FadeInputs<'_>,
) {
    let mut marks = Vec::new();
    if fades.fade_ms != Some(f.fade_ms) {
        fades.clear();
        fades.fade_ms = Some(f.fade_ms);
        for (key, s, _) in sections.iter_mut() {
            let Some(id) = s.gpu_id else {
                continue;
            };
            let fading = decide_fade(s, key, fades, f);
            if fading != s.gpu_fading {
                s.gpu_fading = fading;
                records.set_fading(id, fading);
                marks.push((key, s.listed(key, rows)));
            }
        }
    } else {
        while let Some(key) = fades.pop_due(f.now) {
            // Gone since, or no longer flagged.
            let Some(s) = sections.find_mut(key).filter(|s| s.gpu_fading) else {
                continue;
            };
            // Still fading: meshed again since, with its own end waited for
            // (`decide_fade`), or leaving or held, with none.
            if s.drawn_faded(key, f) {
                continue;
            }
            s.gpu_fading = false;
            records.set_fading(s.gpu_id.expect("flagged sections have records"), false);
            marks.push((key, s.listed(key, rows)));
        }
    }
    for (key, marked) in marks {
        sections.set_marked(key, marked);
    }
}
/// Line segments the hit outline can hold.
pub(super) const MAX_OUTLINE_EDGES: u64 = 256;
/// Staging buffer size for section meshes: a frame of uploads while
/// exploring fits in a few.
pub(super) const SECTION_UPLOAD_CHUNK: u64 = 4 << 20;
/// Section copies are submitted early past this many staged bytes, which
/// bounds the staging memory frames that are not drawn can hold.
pub(super) const SECTION_COPY_LIMIT: u64 = 64 << 20;
/// What compaction copies in a frame, `compact_arena` first and
/// `shrink_translucent` with what it left, and a range more where a call's
/// first is larger (`move_off_page`): a page empties over a few frames, with
/// no hitch.
pub(super) const COMPACT_BUDGET: u64 = 32 << 20;
/// Arena compaction may reclaim below-half-free pages this long after terrain
/// last arrived; large translucent pages also start to shrink then. Retry a
/// failed shrink after `SHRINK_RETRY`.
/// `Renderer::remove_columns` filters each store once rather than looking up every
/// section key from this many keys, or from as many as there are resident sections.
pub(super) const BULK_REMOVAL_KEYS: usize = 256;
pub(super) const SHRINK_SETTLE: std::time::Duration = std::time::Duration::from_secs(1);
pub(super) const SHRINK_RETRY: std::time::Duration = std::time::Duration::from_secs(5);
/// Not before then may settled-view arena compaction or translucent shrinking start.
#[derive(Default)]
pub(super) struct ShrinkGate(pub(super) Option<Instant>);
impl ShrinkGate {
    /// Not before `wait` from `now`, nor before an earlier wait is over.
    pub(super) fn wait(&mut self, now: Instant, wait: std::time::Duration) {
        self.0 = self.0.max(Some(now + wait));
    }
    /// New section meshes can still grow the arenas; edits to resident sections cannot.
    pub(super) fn mesh_arrived(&mut self, now: Instant, was_resident: bool) {
        if !was_resident {
            self.wait(now, SHRINK_SETTLE);
        }
    }
    /// Whether one may start now: the waits are over, and `compact_arena` copied
    /// nothing this frame (it `left` the whole budget).
    pub(super) fn may_start(&self, now: Instant, left: u64) -> bool {
        left == COMPACT_BUDGET && self.0.is_none_or(|at| now >= at)
    }
}

pub(super) type BlockEntityBlock = ([i32; 3], u32);

#[derive(Clone, Copy)]
pub(super) enum SectionVisibility {
    Inside,
    TestBlocks,
    CacheOnly,
}

pub(super) fn select_block_entity_sections<'a>(
    sections: impl Iterator<Item = (&'a SectionKey, &'a Vec<BlockEntityBlock>)> + 'a,
    shown: impl Fn(&SectionKey) -> bool + 'a,
    min_y: i32,
    camera: DVec3,
    frustum: Option<JoinedFrusta>,
    section_marks: impl Fn(&SectionKey, &[BlockEntityBlock]) -> u8 + 'a,
    warm_cache: bool,
) -> impl Iterator<Item = (&'a [BlockEntityBlock], bool, SectionVisibility)> + 'a {
    sections.filter_map(move |(key, blocks)| {
        // Include the same one-block margin as the per-block test.
        let min = (DVec3::new(
            f64::from(key.0 * 16 - 1),
            f64::from(min_y + key.1 * 16 - 1),
            f64::from(key.2 * 16 - 1),
        ) - camera)
            .as_vec3();
        let max = min + Vec3::splat(18.0);
        let distance_squared = Vec3::ZERO.max(min).min(max).length_squared();
        let nearby = distance_squared <= 64.0 * 64.0;
        let mut flags = None;
        let mut flags = || *flags.get_or_insert_with(|| section_marks(key, blocks));
        if !(nearby || (distance_squared <= 256.0 * 256.0 && flags() & 2 != 0)) {
            return None;
        }
        let visibility = match &frustum {
            None => SectionVisibility::Inside,
            Some(v) if v.contains(min, max) => SectionVisibility::Inside,
            Some(v) if v.intersects(min, max) || flags() & 1 != 0 => SectionVisibility::TestBlocks,
            _ if warm_cache && nearby => SectionVisibility::CacheOnly,
            _ => return None,
        };
        shown(key).then_some((blocks.as_slice(), nearby, visibility))
    })
}

pub(super) fn camera_section_blocks(
    (blocks, _, visibility): (&[BlockEntityBlock], bool, SectionVisibility),
) -> impl Iterator<Item = (&BlockEntityBlock, bool)> {
    let inside = matches!(visibility, SectionVisibility::Inside);
    blocks.iter().map(move |block| (block, inside))
}

/// A section on a frustum edge, or retained for an off-screen renderer,
/// still needs the individual model bounds tested.
pub fn block_entity_in_view(
    (pos, state): BlockEntityBlock,
    camera: DVec3,
    frustum: Option<&JoinedFrusta>,
    marks: &[u8],
) -> bool {
    marks
        .get(state as usize)
        .is_some_and(|flags| flags & 1 != 0)
        || frustum.is_none_or(|v| {
            let o = (DVec3::from_array(pos.map(f64::from)) - camera).as_vec3();
            v.intersects(o - Vec3::ONE, o + Vec3::splat(2.0))
        })
}

pub(super) fn collect_block_entities<'a>(
    sections: impl Iterator<Item = (&'a [BlockEntityBlock], bool, SectionVisibility)>,
    camera: DVec3,
    frustum: Option<&JoinedFrusta>,
    marks: &[u8],
    live: impl Fn([i32; 3], u32) -> bool,
) -> (Vec<&'a BlockEntityBlock>, Vec<&'a BlockEntityBlock>) {
    let mut candidates = Vec::new();
    let mut visible = Vec::new();
    for (blocks, nearby, visibility) in sections {
        for block in blocks {
            if !live(block.0, block.1) {
                continue;
            }
            if nearby {
                candidates.push(block);
            }
            let draw = match visibility {
                SectionVisibility::Inside => true,
                SectionVisibility::CacheOnly => false,
                SectionVisibility::TestBlocks => {
                    block_entity_in_view(*block, camera, frustum, marks)
                }
            };
            if draw {
                visible.push(block);
            }
        }
    }
    (visible, candidates)
}

/// `Renderer::block_entity_marks`: the immutable marks table they were worked out for and each
/// section's (membership revision, marks). Keeping the allocation alive prevents address reuse.
#[derive(Default)]
pub(super) struct BlockEntityMarks {
    pub(super) table: Option<Arc<[u8]>>,
    pub(super) sections: FxHashMap<SectionKey, (u64, u8)>,
}

/// The OR of `marks` over `blocks`, remembered while `key`'s membership revision is unchanged.
pub(super) fn cached_section_mark(
    cache: &std::cell::RefCell<BlockEntityMarks>,
    revisions: &FxHashMap<SectionKey, u64>,
    section_count: usize,
    key: &SectionKey,
    blocks: &[([i32; 3], u32)],
    marks: Option<&Arc<[u8]>>,
) -> u8 {
    let Some(marks) = marks else {
        return 0;
    };
    if marks.is_empty() {
        return 0;
    }
    let worked = || {
        blocks.iter().fold(0u8, |all, (_, state)| {
            all | marks.get(*state as usize).copied().unwrap_or(0)
        })
    };
    let Some(&revision) = revisions.get(key) else {
        return worked();
    };
    let mut cache = cache.borrow_mut();
    if !cache
        .table
        .as_ref()
        .is_some_and(|table| Arc::ptr_eq(table, marks))
        || cache.sections.len() > 2 * section_count + 64
    {
        cache.table = Some(marks.clone());
        cache.sections.clear();
    }
    match cache.sections.get(key) {
        Some(&(kept, mark)) if kept == revision => mark,
        _ => {
            let mark = worked();
            cache.sections.insert(*key, (revision, mark));
            mark
        }
    }
}

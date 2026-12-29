//! Flat section draws: where indirect multi-draw is emulated, as on Metal
//! (wgpu replays it as one draw call per indirect entry), the frame's section
//! draws are copied by a compute pass into one index list, in draw order, and
//! drawn with one draw call per run of sections in the same arena page.
//!
//! The picture is the one the per-section draws give: the same triangles
//! from the same vertices in the same order, through the same vertex and
//! fragment code. Only where a vertex finds its section's origin changes:
//! from the instance attribute to a table. A section's vertices fill whole
//! blocks of `GRAIN` vertices of its page (the arena rounds every range up),
//! so each block names one section: its id here, which indexes the frame's
//! camera-relative origins (computed on the CPU exactly as for the instance
//! attribute).
//!
//! With occlusion culling (`cull`), phase 1's draws and the translucent ones
//! are copied before the world pass, as without it. Phase 2's draws are
//! copied after the test, which tells which ones it saw: each run of a page
//! reserves room for all of its draws, the copy packs the seen ones at its
//! start, and the run is drawn indirectly with the count the copy reached.
use super::SolidPipeline;
use super::arena::GRAIN;
use std::sync::atomic::{AtomicU64, Ordering};

/// Monotonic process-wide counter so block table generations never collide across `clear`,
/// `trim`, or `take_tables`.
static NEXT_BLOCK_TABLE_GENERATION: AtomicU64 = AtomicU64::new(1);

fn next_block_table_generation() -> u64 {
    NEXT_BLOCK_TABLE_GENERATION.fetch_add(1, Ordering::Relaxed)
}

#[path = "binding_cache.rs"]
mod binding_cache;
use binding_cache::BindingKey;

pub(super) mod shadow;

/// One section draw for `flatten.wgsl`: index count, first sorted index (or
/// `QUADS` for a solid draw; phase 2: its entry in phase 2's draws), base
/// vertex, first index in the list (phase 2: its draw call in phase 2).
type Range = [u32; 4];

/// Where a group of ranges takes its indices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    /// Solid draws: quads.
    Quads,
    /// Occlusion culling's phase 2: quads, of the sections its test saw.
    Seen,
    /// The native shadow map's solid casters on one arena page.
    Shadow(u32),
    /// Translucent draws: this sorted index page.
    Sorted(u32),
}

/// The frame's draw calls, as `plan` lays them out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Plan {
    phase1_calls: usize,
    solid_calls: usize,
    /// Where each of `prepare`'s marks' calls begin.
    marks: [usize; MARKS],
    /// Where Metal's opaque pass ends and its cutout pass begins in phase 1's calls,
    /// and where its cutout pass begins in phase 2's.
    pass_calls: [usize; 3],
    total: u64,
}
const QUADS: u32 = u32::MAX;
/// The draws `prepare` gives calls of their own from, past the camera's (`usize::MAX`: none):
/// the shadow camera's solid (opaque), cutout, and translucent ones, then each world view's
/// (`view_sections::Sections::marks`).
pub const MARKS: usize = 3 + 2 * crate::render_views::MAX_DRAWN_WORLD_VIEWS;
const GROUP_LIMIT: u32 = 65535;
/// The page keys of the translucent arena (`Renderer::translucent_arena`, Translucent
/// Batching): its page plus this. The section arena's pages are their own keys, all far
/// below it. A call names its key: its vertices come from that arena's page.
pub const TRANSLUCENT_KEYS: u32 = 1 << 10;

/// terrain.wgsl's `arena_page`: the page the solid draws read their vertices from.
pub const ARENA_BINDING: u32 = 19;

struct PageTable {
    /// Section id of every block of the page.
    blocks: wgpu::Buffer,
    /// Monotonic generation bumped on every write to `blocks` (`Flat::place`).
    generation: u64,
    group: Option<wgpu::BindGroup>,
    /// The section arena's page `group` binds at `ARENA_BINDING` (`bind_pages`).
    arena: Option<wgpu::Buffer>,
}

/// A flat list that stays small for as long as the quad culler's index window
/// can give back room. Keep at least 8 MiB of indices once grown that far.
const INDEX_WINDOW: u32 = 1800;
const MIN_INDICES: u64 = 2 << 20;

#[derive(Default)]
struct IndexUsage {
    frames: u32,
    peak: u64,
}

impl IndexUsage {
    fn shrink(&mut self, capacity: u64, used: u64) -> Option<u64> {
        if capacity <= MIN_INDICES {
            return None;
        }
        self.peak = self.peak.max(used);
        self.frames += 1;
        if self.frames < INDEX_WINDOW {
            return None;
        }
        // Leave a quarter of the peak spare for camera turns. Only replace the
        // buffer to save at least half, and wait a full window even on failure.
        let peak = std::mem::take(self).peak;
        let fit = (peak + peak / 4).next_power_of_two().max(MIN_INDICES);
        (fit <= capacity / 2).then_some(fit)
    }
}

/// A run of the frame's index list drawn from one arena page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Call {
    /// The page's key (`TRANSLUCENT_KEYS`).
    pub page: u32,
    pub first: u32,
    pub count: u32,
}

/// One section draw drawn directly (`Flat::direct`) in place of its part of the index list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Direct {
    /// Where its indices would start in the list: `Call::first` counts from there.
    at: u32,
    count: u32,
    /// Its sorted index page, or none for the shared quad indices.
    sorted: Option<u32>,
    first: u32,
    base: u32,
}

/// The draws `flatten` would copy, in draw order, each reading its own indices. Phase 2's
/// are left out: they are drawn indirectly from the list `flatten_seen` makes.
fn direct_plan(ranges: &[Range], segments: &[(Source, u64, u64)], direct: &mut Vec<Direct>) {
    direct.clear();
    for &(source, first, count) in segments {
        let sorted = match source {
            Source::Quads => None,
            Source::Sorted(page) => Some(page),
            Source::Seen | Source::Shadow(_) => continue,
        };
        let ranges = &ranges[first as usize..(first + count) as usize];
        direct.extend(ranges.iter().map(|&[count, first, base, at]| Direct {
            at,
            count,
            sorted,
            first: if sorted.is_some() { first } else { 0 },
            base,
        }));
    }
    direct.sort_unstable_by_key(|d| d.at);
}

/// The draws of `direct` that make up `call`.
fn direct_draws<'a>(direct: &'a [Direct], call: &Call) -> &'a [Direct] {
    let from = direct.partition_point(|d| d.at < call.first);
    let to = direct.partition_point(|d| d.at < call.first + call.count);
    &direct[from..to]
}

struct CachedGroup<const N: usize> {
    key: BindingKey<wgpu::Buffer, N>,
    group: wgpu::BindGroup,
}

pub struct Flat {
    /// The solid draws in one pass (`fs_solid`), where the GPU doesn't hide pixels
    /// by tiles (`split_solid` in `Renderer::draw_frame`: elsewhere than Metal).
    pub solid: SolidPipeline,
    /// The solid draws in two passes, each over its own part of the draws (terrain.wgsl's
    /// `opaque_quad`): the quads with no cutout first, through a shader that never discards,
    /// then the rest.
    pub solid_opaque: SolidPipeline,
    pub solid_cutout: SolidPipeline,
    /// The solid draws as the water mirror's camera draws them (`fs_solid_mirror`).
    pub solid_mirror: wgpu::RenderPipeline,
    pub translucent: wgpu::RenderPipeline,
    /// `solid` and `translucent` as a mirrored world view draws them, culling the front.
    pub(crate) flipped: super::world_views::Flipped,
    flatten: wgpu::ComputePipeline,
    compute_layout: wgpu::BindGroupLayout,
    flatten_seen: wgpu::ComputePipeline,
    seen_layout: wgpu::BindGroupLayout,
    /// Phase 2's draw calls (`DrawIndexedIndirectArgs`), whose index counts
    /// `flatten_seen` makes.
    phase2_calls: wgpu::Buffer,
    phase2_call_capacity: u64,
    phase2_call_data: Vec<[u32; 5]>,
    /// GPU culling's phase 2 uses indirect draws; flat draws without culling do not.
    indirect_execution: bool,
    /// Bindings reused while the range and all GPU buffers are unchanged.
    phase2_group: Option<CachedGroup<4>>,
    groups: Vec<CachedGroup<3>>,
    shadow_filter: std::sync::OnceLock<Option<shadow::Filter>>,
    shadow_groups: Vec<CachedGroup<6>>,
    /// The layout of a page's bind group 1 (shader packs' terrain pipelines share it).
    pub(super) draw_layout: wgpu::BindGroupLayout,
    blocks_per_page: u64,
    /// Blocks of a translucent arena page (`TRANSLUCENT_KEYS`), whose pages are larger.
    translucent_blocks_per_page: u64,
    /// Block tables by page key.
    pages: Vec<Option<PageTable>>,
    /// Each page key's quad looks (`looks::LookGroups`), bound beside the page while a pack
    /// reads them (`bind_looks`).
    looks: Vec<wgpu::BindGroup>,
    /// Cached `(LookGroups::generation, pages.len())` for `bind_looks` steady-state skipping.
    looks_state: Option<(u64, usize)>,
    free_ids: Vec<u32>,
    next_id: u32,
    /// Reusable scratch buffer for `place` block-id uploads.
    block_ids_scratch: Vec<u32>,
    origins: wgpu::Buffer,
    origin_capacity: u64,
    /// Last origins sent by id. An empty table forces a full upload.
    origin_data: Vec<[f32; 4]>,
    /// The frame's index list.
    pub indices: wgpu::Buffer,
    index_capacity: u64,
    index_usage: IndexUsage,
    ranges: wgpu::Buffer,
    range_capacity: u64,
    range_data: Vec<Range>,
    /// Segments of `range_data` by index source: (source, first range,
    /// ranges).
    segments: Vec<(Source, u64, u64)>,
    /// Reusable per-source range buckets for `plan`.
    by_source_scratch: Vec<(Source, Vec<Range>)>,
    empty: wgpu::Buffer,
    /// This frame's draw calls: solid ones (phase 1's, then phase 2's when
    /// culling), then translucent ones.
    pub calls: Vec<Call>,
    /// With occlusion culling and the water mirror (`prepare`'s `mirror`): phase 2's draws
    /// again, every one whole, for the mirror, which is drawn before the test and sees what
    /// the camera's test may hide. Empty otherwise.
    pub mirror_calls: Vec<Call>,
    pub phase1_calls: usize,
    pub solid_calls: usize,
    /// Metal's two solid passes over phase 1: the opaque one draws
    /// `calls[..pass_calls[0]]`, the cutout one `calls[pass_calls[1]..phase1_calls]`;
    /// over phase 2, `calls[phase1_calls..pass_calls[2]]` and the rest.
    pub pass_calls: [usize; 3],
    /// Where a shader pack's shadow camera's solid (opaque), cutout, and translucent calls
    /// begin (`calls.len()` without them): the camera's translucent calls end at the first,
    /// and unsplit shadow solid calls span `[0]..[2]` with `[1] == [2]`.
    pub shadow_calls: [usize; 3],
    /// Where each mark's calls begin (`calls.len()` without them).
    marks: [usize; MARKS],
    /// Frames with fewer sections in view keep the per-section draws.
    pub min_sections: usize,
    range_align: u64,
    /// Phase 2's calls draw their page key as their first instance, as `draw_paged` does:
    /// the visibility buffer's ID pass (`visbuffer`) reads it. The other flat pipelines
    /// have no instance-rate inputs.
    pub page_instances: bool,
    /// Draw each section's range straight from the quad or sorted indices, with its base
    /// vertex, rather than from the list the compute pass writes (`draws_direct`).
    pub direct: bool,
    /// This frame's direct draws (`direct_plan`), when it draws so.
    direct_data: Vec<Direct>,
    /// The index buffers they read: the shared quads, then each sorted page in use.
    direct_quads: Option<wgpu::Buffer>,
    direct_sorted: Vec<(u32, wgpu::Buffer)>,
}

/// Sections in view (and distant tiles) from which a frame is drawn flat.
/// Below it the index list costs the GPU more than the draw calls cost the
/// CPU: on an M4 Pro at render distance 16 (2,900 draws) the copy and the
/// list add about 0.4 ms of GPU time for 0.5–0.8 ms less CPU time; at 32
/// (9,300 draws) the CPU saves 1.3 ms. The bar was 4,096 draws when they
/// were 2.2 to 2.5 per section; a section's draw count now depends on the
/// sides it shows the eye (`mesher::Sides`), so it counts sections.
pub const MIN_SECTIONS: usize = 1600;

/// Whether flat draws exist: vertex shaders can read storage buffers large
/// enough for an index page. A shader pack's terrain draws flat wherever they
/// do; frames without one draw flat only where `for_vanilla` says.
/// `HORIZON_FLAT_DRAWS=1` draws every frame flat, `0` none.
pub fn wanted(adapter: &wgpu::Adapter, device: &wgpu::Device) -> bool {
    std::env::var("HORIZON_FLAT_DRAWS").as_deref() != Ok("0") && supported(adapter, device)
}

/// Whether frames without a shader pack's terrain draw flat: where the backend
/// emulates multi-draw (Metal, past `MIN_SECTIONS`), on Intel Gen11/Gen12's Vulkan
/// driver, on Qualcomm's Adreno under DirectX 12, or with `HORIZON_FLAT_DRAWS=1`.
/// Elsewhere per-section draws stay.
pub fn for_vanilla(info: &wgpu::AdapterInfo) -> bool {
    std::env::var("HORIZON_FLAT_DRAWS").as_deref() == Ok("1")
        || info.backend == wgpu::Backend::Metal
        || is_broken_intel_vulkan(info)
        || is_adreno_dx12(info)
}

/// Whether flat frames skip the compute-written index list and draw each section's range
/// directly: on Metal without indirect draws, which is wgpu-hal's path for Intel Macs without
/// Metal 3. Terrain there shows quads torn across the sky in some frames (#27150, #23303), as
/// a list only partly rewritten for the frame would draw. The per-section pipelines are no way
/// out: they lose cutout leaves on Intel Macs (#12071). `HORIZON_FLAT_DIRECT=1` or `=0`
/// decides instead, on any GPU.
pub fn draws_direct(info: &wgpu::AdapterInfo, indirect_execution: bool) -> bool {
    match std::env::var("HORIZON_FLAT_DIRECT").as_deref() {
        Ok("1") => true,
        Ok("0") => false,
        _ => info.backend == wgpu::Backend::Metal && !indirect_execution,
    }
}

/// Qualcomm's Adreno under DirectX 12 (Windows on Snapdragon, where Auto picks DirectX 12),
/// where wgpu's indirect multi-draw is `ExecuteIndirect`: drawn flat, an X1-45 took 3-11%
/// less GPU time a frame at render distance 12 and 3-13% less at 32 (perf_bench's four
/// scenes, held still), from 389 sections in view up, the same picture. DXGI names
/// Qualcomm `QCOM` (0x4D4F4351); Vulkan, 0x5143.
pub fn is_adreno_dx12(info: &wgpu::AdapterInfo) -> bool {
    info.backend == wgpu::Backend::Dx12 && matches!(info.vendor, 0x4d4f_4351 | 0x5143)
}

/// A released Mesa version from its driver info, allowing distribution suffixes.
/// Development and release-candidate builds do not establish a stable release's safety.
fn parse_mesa_version(driver_info: &str) -> Option<(u32, u32, u32)> {
    let version = driver_info
        .strip_prefix("Mesa ")?
        .split_whitespace()
        .next()?;
    let (version, suffix) = version.split_once('-').unwrap_or((version, ""));
    if suffix.starts_with("devel") || suffix.starts_with("rc") {
        return None;
    }
    let mut parts = version.split('.');
    let version = (
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    );
    parts.next().is_none().then_some(version)
}

/// Intel Gen11 (Ice Lake, Jasper Lake) and Gen12 (Tiger Lake, Rocket Lake,
/// Alder Lake, Raptor Lake) ANV Vulkan drivers had broken `first_instance` for
/// instance-step vertex attributes (#3529, #4599, #19080), causing terrain
/// sections to be drawn with another section's origin and flicker.
///
/// PR #15007 tested Raptor Lake (RPL-U, 0xa7a1) on Mesa 26.0.8 without terrain
/// flicker. Allow indirect multi-draw and GPU culling for Raptor Lake from that
/// release; earlier or unidentified drivers keep the workaround.
pub fn is_broken_intel_vulkan(info: &wgpu::AdapterInfo) -> bool {
    if info.backend != wgpu::Backend::Vulkan || info.vendor != 0x8086 {
        return false;
    }

    let is_raptor_lake = matches!(info.device, 0xa700..=0xa7ff)
        || info.name.contains("RPL")
        || info.name.contains("Raptor Lake");

    if is_raptor_lake
        && parse_mesa_version(&info.driver_info).is_some_and(|version| version >= (26, 0, 8))
    {
        return false;
    }

    matches!(
        info.device,
        0x8a50..=0x8a71 // Gen11: Ice Lake
            | 0x4e55 // Gen11: Jasper Lake (UHD Graphics, #19080)
            | 0x4e61
            | 0x4e71
            | 0x9a40..=0x9a7f // Gen12: Tiger Lake
            | 0x4c80..=0x4c9a // Gen12: Rocket Lake
            | 0x4600..=0x46ff // Gen12: Alder Lake (incl. 0x46a8 in #4599)
            | 0xa700..=0xa7ff // Gen12: Raptor Lake
    ) || [
        "ICL",
        "Ice Lake",
        "JSL",
        "Jasper Lake",
        "TGL",
        "Tiger Lake",
        "RKL",
        "Rocket Lake",
        "ADL",
        "Alder Lake",
        "RPL",
        "Raptor Lake",
    ]
    .iter()
    .any(|tag| info.name.contains(tag))
}

fn supported(adapter: &wgpu::Adapter, device: &wgpu::Device) -> bool {
    let flags = adapter.get_downlevel_capabilities().flags;
    let limits = device.limits();
    flags.contains(wgpu::DownlevelFlags::VERTEX_STORAGE | wgpu::DownlevelFlags::COMPUTE_SHADERS)
        && limits.max_storage_buffers_per_shader_stage >= 3
        && (limits.max_storage_buffer_binding_size >= super::arena::PAGE_BYTES
            || software_as_card(&adapter.get_info()))
}

/// Mesa's software drivers bind 128 MiB. The arena's pages are that small there
/// (`Arena::with_usage`), which is enough for a recording's short render distance.
fn software_as_card(info: &wgpu::AdapterInfo) -> bool {
    super::is_software(info.device_type) && !super::spares_software(info)
}

fn storage(binding: u32, stage: wgpu::ShaderStages, read_only: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: stage,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

/// `buffer`, for one a frame grows: `None` where there was no room for it (#13624).
fn grown(
    device: &wgpu::Device,
    label: &str,
    size: u64,
    usage: wgpu::BufferUsages,
) -> Option<wgpu::Buffer> {
    super::frame_targets::made(device, super::frame_targets::Kind::Buffers, || {
        buffer(device, label, size, usage)
    })
}

fn buffer(
    device: &wgpu::Device,
    label: &str,
    size: u64,
    usage: wgpu::BufferUsages,
) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: size.max(16),
        // Tests read the tables back.
        usage: usage
            | wgpu::BufferUsages::COPY_DST
            | if cfg!(test) {
                wgpu::BufferUsages::COPY_SRC
            } else {
                wgpu::BufferUsages::empty()
            },
        mapped_at_creation: false,
    })
}

/// Lays out the frame's index list: each draw's range (destinations in draw
/// order) grouped by index source into `ranges`, every group padded to
/// `align` entries for binding, with `segments` naming each group; and the
/// draw calls, one per run of draws in the same vertex page, phase 1's solid
/// ones, phase 2's (draws `phase1_draws..solid_draws`) and translucent ones
/// apart. A phase 2 range names its draw in phase 2 and its call in phase 2
/// instead of a destination: the call's room holds all of its draws. Draws
/// from `marks[0]` (shadow solid/opaque), `marks[1]` (shadow cutout), and
/// `marks[2]` (shadow translucent) on are a shader pack's shadow camera's,
/// with calls of their own. Phase 1's draws before
/// `passes[0]` and from `passes[1]` on, the two solid passes' on Metal, too,
/// and phase 2's from `passes[2]` on (its cutout pass's). Draws `skip` are
/// drawn indirectly instead (a shader pack's shadow camera's solid ones,
/// `gfx::pack_shadow_indirect`): no indices, no calls.
fn fill_block_ids(scratch: &mut Vec<u32>, id: u32, vertices: u64) {
    let count = vertices.div_ceil(GRAIN) as usize;
    scratch.clear();
    scratch.resize(count, id);
}

fn plan(
    draws: &[[u32; 5]],
    pages: &[(u32, Option<u32>)],
    phase1_draws: usize,
    solid_draws: usize,
    marks: [usize; MARKS],
    passes: [usize; 3],
    skip: std::ops::Range<usize>,
    cull_shadow: bool,
    align: u64,
    key: impl Fn(u32, Option<u32>) -> u32,
    calls: &mut Vec<Call>,
    ranges: &mut Vec<Range>,
    segments: &mut Vec<(Source, u64, u64)>,
    by_source: &mut Vec<(Source, Vec<Range>)>,
) -> Plan {
    calls.clear();
    ranges.clear();
    segments.clear();
    for (_, list) in by_source.iter_mut() {
        list.clear();
    }
    let (mut phase1_calls, mut solid_calls) = (None, None);
    let mut mark_calls = [None; MARKS];
    let mut pass_calls = [None; 3];
    let mut total = 0u64;
    // The next draw that begins a part: thousands of draws lie between two.
    let next_start = |from: usize| {
        let all = [phase1_draws, solid_draws].into_iter().chain(marks);
        let after = all.chain(passes).filter(|&start| start >= from);
        after.min().unwrap_or(usize::MAX)
    };
    let mut start = next_start(0);
    // The last draw's list in `by_source`, most often the next one's too.
    let mut list_at = 0;
    for (i, (d, &(page, sorted))) in draws.iter().zip(pages).enumerate() {
        let starts = i == start;
        if starts {
            start = next_start(i + 1);
            if i == phase1_draws {
                phase1_calls = Some(calls.len());
            }
            if i == solid_draws {
                solid_calls = Some(calls.len());
            }
            for (k, _) in marks.iter().enumerate().filter(|m| *m.1 == i) {
                mark_calls[k] = Some(calls.len());
            }
            for (k, _) in passes.iter().enumerate().filter(|p| *p.1 == i) {
                pass_calls[k] = Some(calls.len());
            }
        }
        if skip.contains(&i) {
            continue;
        }
        let page = key(page, sorted);
        match calls.last_mut() {
            Some(last) if last.page == page && !starts => last.count += d[0],
            _ => calls.push(Call {
                page,
                first: total as u32,
                count: d[0],
            }),
        }
        let (source, range) = match sorted {
            Some(super::UNSORTED_TRANSLUCENT_INDEX) => {
                (Source::Quads, [d[0], QUADS, d[3], total as u32])
            }
            Some(p) => (Source::Sorted(p), [d[0], d[2], d[3], total as u32]),
            None if (phase1_draws..solid_draws).contains(&i) => (
                Source::Seen,
                [
                    d[0],
                    (i - phase1_draws) as u32,
                    d[3],
                    (calls.len() - 1 - phase1_calls.unwrap_or(0)) as u32,
                ],
            ),
            None if cull_shadow && (marks[0]..marks[2]).contains(&i) => {
                // The light's calls follow the camera's phase 2 indirect draws.
                let preceding = solid_calls.unwrap() - phase1_calls.unwrap();
                let call = preceding + (calls.len() - 1 - mark_calls[0].unwrap());
                (Source::Shadow(page), [d[0] / 6, 0, d[3], call as u32])
            }
            None => (Source::Quads, [d[0], QUADS, d[3], total as u32]),
        };
        total += u64::from(d[0]);
        // Most ranges are ordinary quads. Make them the first segment in place,
        // saving a second copy of the largest list and a bucket lookup per draw.
        if source == Source::Quads {
            ranges.push(range);
            continue;
        }
        if by_source.get(list_at).is_none_or(|(s, _)| *s != source) {
            let known = by_source.iter().position(|(s, _)| *s == source);
            list_at = known.unwrap_or_else(|| {
                by_source.push((source, Vec::new()));
                by_source.len() - 1
            });
        }
        let list = &mut by_source[list_at].1;
        if let Source::Shadow(_) = source {
            let group = shadow::GROUP_QUADS;
            let [quads, _, base, call] = range;
            for first in (0..quads).step_by(group as usize) {
                list.push([(quads - first).min(group), first, base, call]);
            }
        } else {
            list.push(range);
        }
    }
    if !ranges.is_empty() {
        let count = ranges.len() as u64;
        segments.push((Source::Quads, 0, count));
        ranges.resize(count.next_multiple_of(align) as usize, [0; 4]);
    }
    for (source, list) in by_source.iter() {
        if list.is_empty() {
            continue;
        }
        segments.push((*source, ranges.len() as u64, list.len() as u64));
        ranges.extend_from_slice(list);
        let padded = (ranges.len() as u64).next_multiple_of(align);
        ranges.resize(padded as usize, [0; 4]);
    }
    let solid_calls = solid_calls.unwrap_or(calls.len());
    let phase1_calls = phase1_calls.unwrap_or(calls.len()).min(solid_calls);
    Plan {
        phase1_calls,
        solid_calls,
        marks: mark_calls.map(|c| c.unwrap_or(calls.len())),
        pass_calls: {
            let [opaque, cutout, phase2] = pass_calls.map(|c| c.unwrap_or(calls.len()));
            [
                opaque.min(phase1_calls),
                cutout.min(phase1_calls),
                phase2.clamp(phase1_calls, solid_calls),
            ]
        },
        total,
    }
}

/// The water mirror's copy of phase 2 (`Flat::mirror_calls`): draws `phase2` (but `skip`, and
/// those whose section `keep` turns down by the draw's first instance) as quads, whole, from
/// index `total` on, after every index `plan` laid out; their ranges a
/// segment of their own, padded as `plan` pads them. Returns the new total.
fn mirror_plan(
    draws: &[[u32; 5]],
    pages: &[(u32, Option<u32>)],
    phase2: std::ops::Range<usize>,
    skip: &std::ops::Range<usize>,
    keep: &dyn Fn(u32) -> bool,
    mut total: u64,
    align: u64,
    calls: &mut Vec<Call>,
    ranges: &mut Vec<Range>,
    segments: &mut Vec<(Source, u64, u64)>,
) -> u64 {
    let first = ranges.len() as u64;
    for i in phase2.filter(|i| !skip.contains(i) && keep(draws[*i][4])) {
        let (d, page) = (draws[i], pages[i].0);
        match calls.last_mut() {
            Some(last) if last.page == page => last.count += d[0],
            _ => calls.push(Call {
                page,
                first: total as u32,
                count: d[0],
            }),
        }
        ranges.push([d[0], QUADS, d[3], total as u32]);
        total += u64::from(d[0]);
    }
    let count = ranges.len() as u64 - first;
    if count > 0 {
        ranges.resize(
            (ranges.len() as u64).next_multiple_of(align) as usize,
            [0; 4],
        );
        segments.push((Source::Quads, first, count));
    }
    total
}

/// A visible tile's instance carries its backing level. When it also casts a
/// shadow, skip the caster before comparing either value with the last frame.
/// Each list has unique ids. When both are present, use one bit per id.
pub(super) fn tile_origins<'a, T>(
    visible: &'a [T],
    shadow: &'a [T],
    seen: &'a mut Vec<u32>,
    origin: impl Fn(&T) -> Option<(u32, [f32; 4])> + 'a,
) -> impl Iterator<Item = (u32, [f32; 4])> + 'a {
    let both = !visible.is_empty() && !shadow.is_empty();
    seen.clear();
    let tiles = visible.iter().chain(shadow).filter_map(origin);
    tiles.filter(move |&(id, _)| {
        if !both {
            return true;
        }
        let word = (id / u32::BITS) as usize;
        let bit = 1 << (id % u32::BITS);
        if word >= seen.len() {
            seen.resize(word + 1, 0);
        }
        let first = seen[word] & bit == 0;
        seen[word] |= bit;
        first
    })
}

/// Scatter into the previous table, returning a single contiguous upload. Flat
/// draws only read the ids listed this frame. Turning the camera can expose
/// just a few new ids, while moving it usually changes nearly all of them.
/// Views of a section agree on its origin. `tile_origins` resolves tile overlaps.
fn update_origins(
    data: &mut Vec<[f32; 4]>,
    next_id: u32,
    origins: impl Iterator<Item = (u32, [f32; 4])>,
) -> std::ops::Range<usize> {
    let reset = data.is_empty();
    data.resize(next_id as usize, [0.0; 4]);
    let (mut first, mut end) = (usize::MAX, 0);
    // Let each of the chained view and shadow iterators run its own loop.
    origins.for_each(|(id, origin)| {
        let id = id as usize;
        if data.len() <= id {
            data.resize(id + 1, [0.0; 4]);
        }
        let slot = &mut data[id];
        // Once inside the upload, a comparison can't save any work.
        if !(first..end).contains(&id) && slot.map(f32::to_bits) != origin.map(f32::to_bits) {
            first = first.min(id);
            end = end.max(id + 1);
        }
        *slot = origin;
    });
    if reset {
        0..data.len()
    } else {
        first.min(end)..end
    }
}

impl Flat {
    /// `pipeline(layout, label, vertex entry, fragment entry, blend, cull, pulled)` builds a
    /// terrain pipeline as the per-section ones, without the origin buffer, and without
    /// vertex buffers when `pulled` (its vertex shader reads the page, `ARENA_BINDING`);
    /// `solid(layout, label, vertex entry, fragment entry)` a pulled solid one.
    /// Backends that cannot compile the flatten pipelines use per-section draws.
    pub fn new(
        device: &wgpu::Device,
        terrain_layout: &wgpu::BindGroupLayout,
        page_vertices: u64,
        min_sections: usize,
        indirect_execution: bool,
        pipeline: impl Fn(
            &wgpu::PipelineLayout,
            &str,
            &str,
            &str,
            Option<wgpu::BlendState>,
            Option<wgpu::Face>,
            bool,
        ) -> wgpu::RenderPipeline
        + Sync,
        solid: impl Fn(&wgpu::PipelineLayout, &str, &str, &str, wgpu::Face) -> SolidPipeline + Sync,
    ) -> Option<Self> {
        let vertex = wgpu::ShaderStages::VERTEX;
        let compute = wgpu::ShaderStages::COMPUTE;
        let (vtm, vm) = if super::surface_setup::mesh_shader::on(device) {
            (
                vertex | wgpu::ShaderStages::TASK | wgpu::ShaderStages::MESH | compute,
                vertex | wgpu::ShaderStages::MESH,
            )
        } else {
            (vertex, vertex)
        };
        let draw_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Flat section draws"),
            entries: &[
                storage(0, vtm, true),
                storage(1, vtm, true),
                storage(ARENA_BINDING, vm, true),
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Flat terrain layout"),
            bind_group_layouts: &[Some(terrain_layout), Some(&draw_layout)],
            ..Default::default()
        });
        // Some GL drivers advertise compute support via extensions even though
        // wgpu cannot emit a compute shader for the context's GLSL version.
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
        let compute_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Flatten section draws"),
            entries: &[
                storage(0, compute, true),
                storage(1, compute, true),
                storage(2, compute, false),
            ],
        });
        let seen_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Flatten phase 2 section draws"),
            entries: &[
                storage(0, compute, true),
                storage(2, compute, false),
                storage(3, compute, true),
                storage(4, compute, false),
            ],
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Flatten section draws"),
            source: wgpu::ShaderSource::Wgsl(include_str!("flatten.wgsl").into()),
        });
        let compute_pipeline = |layout: &wgpu::BindGroupLayout, entry| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("Flatten section draws"),
                layout: Some(
                    &device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                        label: Some("Flatten section draws"),
                        bind_group_layouts: &[Some(layout)],
                        ..Default::default()
                    }),
                ),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let flatten = compute_pipeline(&compute_layout, "flatten");
        let flatten_seen = compute_pipeline(&seen_layout, "flatten_seen");
        let internal = pollster::block_on(internal.pop());
        let validation = pollster::block_on(validation.pop());
        if let Some(error) = internal.or(validation) {
            log::warn!("Horizon renderer: drawing terrain per section ({error})");
            return None;
        }
        let storage_usage = wgpu::BufferUsages::STORAGE;
        let (back, front) = (wgpu::Face::Back, wgpu::Face::Front);
        // The draws read either layout of the quads (`mesher::packed`, `fluid_records`)
        // from the page.
        let blend = Some(wgpu::BlendState::ALPHA_BLENDING);
        super::reuse::together! { super::reuse::side_by_side(device);
            let all = solid(&layout, "Terrain solid (flat)", "vs_section_flat", "fs_solid", back);
            let opaque = solid(
                &layout,
                "Terrain solid opaque (flat)",
                "vs_section_flat_opaque",
                "fs_opaque",
                back,
            );
            let cutout = solid(
                &layout,
                "Terrain solid cutout (flat)",
                "vs_section_flat_cutout",
                "fs_solid",
                back,
            );
            // The mirror flips the winding: its solid terrain culls the front.
            let mirror = pipeline(
                &layout,
                "Terrain solid mirrored (flat)",
                "vs_section_flat",
                "fs_solid_mirror",
                None,
                Some(front),
                true,
            );
            let translucent = pipeline(
                &layout,
                "Terrain translucent (flat)",
                "vs_section_flat",
                "fs_translucent",
                blend,
                Some(back),
                true,
            );
            let flipped_solid = solid(
                &layout,
                "Terrain solid flipped (flat)",
                "vs_section_flat",
                "fs_solid",
                front,
            );
            let flipped_translucent = pipeline(
                &layout,
                "Terrain translucent flipped (flat)",
                "vs_section_flat",
                "fs_translucent",
                blend,
                Some(front),
                true,
            );
        }
        Some(Self {
            looks: Vec::new(),
            solid: all,
            solid_opaque: opaque,
            solid_cutout: cutout,
            solid_mirror: mirror,
            translucent,
            flipped: super::world_views::Flipped {
                solid: flipped_solid,
                translucent: flipped_translucent,
            },
            flatten,
            compute_layout,
            flatten_seen,
            seen_layout,
            phase2_calls: buffer(
                device,
                "Flat section draw calls, phase 2",
                20,
                storage_usage
                    | if indirect_execution {
                        wgpu::BufferUsages::INDIRECT
                    } else {
                        wgpu::BufferUsages::empty()
                    },
            ),
            phase2_call_capacity: 1,
            phase2_call_data: Vec::new(),
            indirect_execution,
            phase2_group: None,
            groups: Vec::new(),
            shadow_filter: std::sync::OnceLock::new(),
            shadow_groups: Vec::new(),
            draw_layout,
            blocks_per_page: page_vertices.div_ceil(GRAIN),
            translucent_blocks_per_page: page_vertices.div_ceil(GRAIN),
            pages: Vec::new(),
            looks_state: None,
            free_ids: Vec::new(),
            next_id: 0,
            block_ids_scratch: Vec::new(),
            origins: buffer(device, "Section origins by id", 16, storage_usage),
            origin_capacity: 1,
            origin_data: Vec::new(),
            indices: buffer(
                device,
                "Flat section indices",
                16,
                wgpu::BufferUsages::INDEX | storage_usage,
            ),
            index_capacity: 4,
            index_usage: IndexUsage::default(),
            ranges: buffer(device, "Flat section ranges", 16, storage_usage),
            range_capacity: 1,
            range_data: Vec::new(),
            segments: Vec::new(),
            by_source_scratch: Vec::new(),
            empty: buffer(device, "No sorted indices", 16, storage_usage),
            calls: Vec::new(),
            mirror_calls: Vec::new(),
            phase1_calls: 0,
            solid_calls: 0,
            pass_calls: [0; 3],
            shadow_calls: [0; 3],
            marks: [0; MARKS],
            min_sections,
            range_align: (u64::from(device.limits().min_storage_buffer_offset_alignment) / 16)
                .max(1),
            page_instances: false,
            direct: false,
            direct_data: Vec::new(),
            direct_quads: None,
            direct_sorted: Vec::new(),
        })
    }
    /// A section uploaded to `vertices` vertices from `start` of the page keyed `page`:
    /// its id, which its blocks now name (written through `uploads` in `encoder`).
    pub fn add(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        uploads: &mut super::upload::Uploads,
        page: u32,
        start: u64,
        vertices: u64,
    ) -> u32 {
        let id = self.free_ids.pop().unwrap_or_else(|| {
            self.next_id += 1;
            self.next_id - 1
        });
        self.place(device, encoder, uploads, id, page, start, vertices);
        id
    }
    /// Makes the blocks of `vertices` vertices from `start` of the page keyed `page` name
    /// `id`: a section's other range (its translucent quads, in the translucent arena), or
    /// a range that moved.
    pub fn place(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        uploads: &mut super::upload::Uploads,
        id: u32,
        page: u32,
        start: u64,
        vertices: u64,
    ) {
        let blocks = if page >= TRANSLUCENT_KEYS {
            self.translucent_blocks_per_page
        } else {
            self.blocks_per_page
        };
        let page = page as usize;
        if self.pages.len() <= page {
            self.pages.resize_with(page + 1, || None);
        }
        let table = self.pages[page].get_or_insert_with(|| PageTable {
            // Copied whole into the visibility buffer's table of every page (`visbuffer`).
            blocks: buffer(
                device,
                "Section ids by block",
                blocks * 4,
                wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            ),
            generation: 0,
            group: None,
            arena: None,
        });
        table.generation = next_block_table_generation();
        let first = start / GRAIN;
        fill_block_ids(&mut self.block_ids_scratch, id, vertices);
        uploads.buffer(
            encoder,
            &table.blocks,
            first * 4,
            bytemuck::cast_slice(&self.block_ids_scratch),
        );
    }
    /// The block table of the page keyed `page`, for tests that read it back.
    #[cfg(test)]
    pub(super) fn blocks(&self, page: u32) -> &wgpu::Buffer {
        &self.pages[page as usize]
            .as_ref()
            .expect("a page table")
            .blocks
    }
    /// The most vertices a page of the translucent arena holds: its block tables' size.
    /// Tables made before keep theirs, so this goes with `clear`.
    pub fn set_translucent_page_vertices(&mut self, vertices: u64) {
        self.translucent_blocks_per_page = vertices.div_ceil(GRAIN);
    }
    pub fn remove(&mut self, id: u32) {
        self.free_ids.push(id);
    }
    pub fn clear(&mut self) {
        // The sorted pages go with the arenas': nothing here may keep them.
        self.index_usage = IndexUsage::default();
        self.drop_direct();
        self.pages.clear();
        self.looks.clear();
        self.looks_state = None;
        self.groups.clear();
        self.shadow_groups.clear();
        self.phase2_group = None;
        self.free_ids.clear();
        self.next_id = 0;
        self.forget_origins();
        for (_, list) in &mut self.by_source_scratch {
            list.clear();
        }
        self.block_ids_scratch.clear();
    }
    /// A world left (`Renderer::release_world_memory`): as `clear`, and the frame's grown
    /// buffers and scratch give the room back to the sizes `new` made (#19332); the next
    /// world's frames fill and grow them again. A buffer the device has no room to replace
    /// keeps its grown size, as `reset_world_buffers` leaves the buffers it cannot replace.
    /// A dimension change runs `clear` alone: the world stays, and its buffers keep their
    /// room.
    pub fn release(&mut self, device: &wgpu::Device) {
        self.clear();
        self.unbind();
        self.origin_data.shrink_to_fit();
        self.range_data.clear();
        self.range_data.shrink_to_fit();
        self.segments.clear();
        self.segments.shrink_to_fit();
        self.phase2_call_data.clear();
        self.phase2_call_data.shrink_to_fit();
        for (_, list) in &mut self.by_source_scratch {
            list.shrink_to_fit();
        }
        self.by_source_scratch.shrink_to_fit();
        self.block_ids_scratch.shrink_to_fit();
        self.direct_data.shrink_to_fit();
        self.direct_sorted.shrink_to_fit();
        let storage = wgpu::BufferUsages::STORAGE;
        if let Some(origins) = grown(device, "Section origins by id", 16, storage) {
            self.origins = origins;
            self.origin_capacity = 1;
        }
        if let Some(indices) = grown(
            device,
            "Flat section indices",
            16,
            wgpu::BufferUsages::INDEX | storage,
        ) {
            self.indices = indices;
            self.index_capacity = 4;
        }
        if let Some(ranges) = grown(device, "Flat section ranges", 16, storage) {
            self.ranges = ranges;
            self.range_capacity = 1;
        }
        let phase2_usage = storage
            | if self.indirect_execution {
                wgpu::BufferUsages::INDIRECT
            } else {
                wgpu::BufferUsages::empty()
            };
        if let Some(calls) = grown(device, "Flat section draw calls, phase 2", 20, phase2_usage) {
            self.phase2_calls = calls;
            self.phase2_call_capacity = 1;
        }
    }
    /// Takes over `from`'s block tables and section ids, with the arenas they describe
    /// (`Renderer::take_world`). Their bind groups name `from`'s origins: `bind_pages` makes
    /// them again.
    pub fn take_tables(&mut self, from: &mut Self) {
        self.clear();
        self.pages = std::mem::take(&mut from.pages);
        for table in self.pages.iter_mut().flatten() {
            (table.group, table.arena) = (None, None);
        }
        self.free_ids = std::mem::take(&mut from.free_ids);
        self.next_id = from.next_id;
        self.translucent_blocks_per_page = from.translucent_blocks_per_page;
    }
    /// Forgets the tables of pages the arenas released (`live`, by page key).
    pub fn trim(&mut self, live: impl Fn(u32) -> bool) {
        for (i, page) in self.pages.iter_mut().enumerate() {
            if page.is_some() && !live(i as u32) {
                *page = None;
            }
        }
    }
    /// The last upload cannot be reused, e.g. its encoder was discarded.
    pub(super) fn forget_origins(&mut self) {
        self.origin_data.clear();
    }
    /// Uploads changed camera-relative origins by section id into `self.origins`, growing
    /// the storage buffer if needed and resetting cached page bind groups so `bind_pages` rebinds.
    /// `false`, with nothing uploaded and the old buffer kept, where there was no room to grow it
    /// (#13624).
    pub fn write_origins(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        uploads: &mut super::upload::Uploads,
        origins: impl Iterator<Item = (u32, [f32; 4])>,
    ) -> bool {
        let mut changed = update_origins(&mut self.origin_data, self.next_id, origins);
        if self.origin_data.len() as u64 > self.origin_capacity {
            let capacity = (self.origin_data.len() as u64).next_power_of_two();
            let usage = wgpu::BufferUsages::STORAGE;
            let Some(origins) = grown(device, "Section origins by id", capacity * 16, usage) else {
                self.forget_origins();
                return false;
            };
            self.origin_capacity = capacity;
            self.origins = origins;
            changed = 0..self.origin_data.len();
            for page in self.pages.iter_mut().flatten() {
                page.group = None;
            }
        }
        if !changed.is_empty() {
            uploads.buffer(
                encoder,
                &self.origins,
                changed.start as u64 * 16,
                bytemuck::cast_slice(&self.origin_data[changed]),
            );
        }
        true
    }
    /// Lets go of the frame's direct draws and the index buffers they read.
    fn drop_direct(&mut self) {
        self.direct_data.clear();
        self.direct_quads = None;
        self.direct_sorted.clear();
    }
    /// Lets go of the frame's flat bindings and calls: it draws section by section.
    fn unbind(&mut self) {
        self.drop_direct();
        self.phase2_group = None;
        self.groups.clear();
        self.shadow_groups.clear();
        self.calls.clear();
        self.mirror_calls.clear();
        self.phase1_calls = 0;
        self.solid_calls = 0;
        self.shadow_calls = [0; 3];
        self.marks = [0; MARKS];
        self.pass_calls = [0; 3];
    }
    /// Builds the frame's index list from `draws` (`DrawIndexedIndirectArgs`:
    /// index count, instances, first index, base vertex, first instance),
    /// solid ones first, with their (vertex page, sorted index page) and
    /// the origins of the sections they draw by id. Records the copy into
    /// `encoder`; `calls` then lists the frame's draw calls. False when the
    /// frame cannot be drawn flat (the per-section draws then apply), as where there was no room
    /// to grow its tables (#13624).
    ///
    /// When culling, the solid draws from `phase1_draws` are phase 2's, which
    /// `phase2` holds as the test leaves them: `flatten_phase2` copies them.
    /// Draws from `shadow` on are a shader pack's shadow camera's (`plan`), and
    /// draws `skip`, drawn indirectly, are left out. `mirror`: the water mirror draws this
    /// frame, and gets phase 2's draws whole in `mirror_calls`, but those of the sections it
    /// turns down by the draw's first instance (wholly below the water, which it cuts away).
    /// `quads`: the shared quad indices. `reads_list`: something may read the index list itself
    /// (a shader pack's geometry stage), so it is made even where the draws are direct.
    pub(super) fn prepare(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        uploads: &mut super::upload::Uploads,
        draws: &[[u32; 5]],
        pages: &[(u32, Option<u32>)],
        phase1_draws: usize,
        solid_draws: usize,
        marks: [usize; MARKS],
        passes: [usize; 3],
        skip: std::ops::Range<usize>,
        phase2: Option<&wgpu::Buffer>,
        mirror: Option<&dyn Fn(u32) -> bool>,
        translucent_arena: bool,
        origins: impl Iterator<Item = (u32, [f32; 4])>,
        sorted_page: impl Fn(u32) -> wgpu::Buffer,
        quads: &wgpu::Buffer,
        reads_list: bool,
        shadow: Option<(&super::arena::Arena, shadow::View)>,
        timing: Option<&mut super::pack_timing::PassTiming>,
    ) -> bool {
        let phase2 = phase2.filter(|_| self.indirect_execution);
        let shadow = shadow.filter(|_| {
            self.indirect_execution
                && !self.direct
                && self
                    .shadow_filter
                    .get_or_init(|| shadow::Filter::new(device))
                    .is_some()
        });
        let phase1_draws = if phase2.is_some() {
            phase1_draws
        } else {
            solid_draws
        };
        // Origins by section id.
        if !self.write_origins(device, encoder, uploads, origins) {
            self.unbind();
            return false;
        }
        // The camera can have only solid draws, all drawn indirectly by the quad culler.
        // The vertex shader still needs the flat origins, but there's no list to flatten.
        if solid_draws > 0 && solid_draws == draws.len() && skip == (0..solid_draws) {
            self.unbind();
            return true;
        }
        let Plan {
            phase1_calls,
            solid_calls,
            marks: mark_calls,
            pass_calls,
            mut total,
        } = plan(
            draws,
            pages,
            phase1_draws,
            solid_draws,
            marks,
            passes,
            skip.clone(),
            shadow.is_some(),
            self.range_align,
            // Translucent draws, and only they, have sorted indices.
            |page, sorted| match sorted {
                Some(_) if translucent_arena => page + TRANSLUCENT_KEYS,
                _ => page,
            },
            &mut self.calls,
            &mut self.range_data,
            &mut self.segments,
            &mut self.by_source_scratch,
        );
        self.phase1_calls = phase1_calls;
        self.solid_calls = solid_calls;
        self.mirror_calls.clear();
        if let Some(keep) = mirror.filter(|_| phase2.is_some()) {
            total = mirror_plan(
                draws,
                pages,
                phase1_draws..solid_draws,
                &skip,
                keep,
                total,
                self.range_align,
                &mut self.mirror_calls,
                &mut self.range_data,
                &mut self.segments,
            );
        }
        self.shadow_calls = [mark_calls[0], mark_calls[1], mark_calls[2]];
        self.marks = mark_calls;
        self.pass_calls = pass_calls;
        if total == 0 || total * 4 > device.limits().max_storage_buffer_binding_size {
            // Do not retain bindings for a frame that cannot use flat draws.
            self.unbind();
            return false;
        }
        self.drop_direct();
        if self.direct {
            direct_plan(&self.range_data, &self.segments, &mut self.direct_data);
            self.direct_quads = Some(quads.clone());
            self.direct_sorted.extend(self.segments.iter().filter_map(
                |&(source, ..)| match source {
                    Source::Sorted(page) => Some((page, sorted_page(page))),
                    _ => None,
                },
            ));
        }
        let list = !self.direct || reads_list || phase2.is_some();
        // Each table that has to grow is made before any is kept: without the room for one
        // (#13624) the frame draws section by section, and the old ones stay.
        let ranges = self.range_data.len() as u64;
        let filtered = if shadow.is_some() {
            &self.calls[mark_calls[0]..mark_calls[2]]
        } else {
            &[]
        };
        let phase2_calls = (solid_calls - phase1_calls + filtered.len()) as u64;
        let phase2_usage = wgpu::BufferUsages::STORAGE
            | if self.indirect_execution {
                wgpu::BufferUsages::INDIRECT
            } else {
                wgpu::BufferUsages::empty()
            };
        let grow = |needed: u64, capacity: u64, label, stride, usage| {
            if needed <= capacity {
                return Some(None);
            }
            let capacity = needed.next_power_of_two();
            grown(device, label, capacity * stride, usage).map(|b| Some((capacity, b)))
        };
        let (Some(new_ranges), Some(new_indices), Some(new_calls)) = (
            grow(
                ranges,
                self.range_capacity,
                "Flat section ranges",
                16,
                wgpu::BufferUsages::STORAGE,
            ),
            grow(
                if list { total } else { 0 },
                self.index_capacity,
                "Flat section indices",
                4,
                wgpu::BufferUsages::INDEX | wgpu::BufferUsages::STORAGE,
            ),
            grow(
                phase2_calls,
                self.phase2_call_capacity,
                "Flat section draw calls, phase 2",
                20,
                phase2_usage,
            ),
        ) else {
            self.unbind();
            return false;
        };
        if let Some((capacity, buffer)) = new_ranges {
            (self.range_capacity, self.ranges) = (capacity, buffer);
        }
        if let Some((capacity, buffer)) = new_indices {
            (self.index_capacity, self.indices) = (capacity, buffer);
        }
        // Count the frame that grew the list too. A peak anywhere in the
        // window keeps its room, even when it was the first frame.
        if list
            && let Some(capacity) = self.index_usage.shrink(self.index_capacity, total)
            && let Some(buffer) = super::arena::try_create(
                device,
                "Flat section indices",
                capacity * 4,
                self.indices.usage(),
            )
        {
            // Flatten writes the whole list anew, including the mirror's copy.
            // If the smaller buffer failed, the current one still fits.
            (self.index_capacity, self.indices) = (capacity, buffer);
        }
        if let Some((capacity, buffer)) = new_calls {
            (self.phase2_call_capacity, self.phase2_calls) = (capacity, buffer);
        }
        if !list {
            self.phase2_group = None;
            self.groups.clear();
            self.shadow_groups.clear();
            return true;
        }
        uploads.buffer(
            encoder,
            &self.ranges,
            0,
            bytemuck::cast_slice(&self.range_data),
        );
        // Phase 2's calls start empty, each at the start of its room.
        self.phase2_call_data.clear();
        let page_instances = self.page_instances;
        self.phase2_call_data.extend(
            self.calls[phase1_calls..solid_calls]
                .iter()
                .map(|c| [0, 1, c.first, 0, if page_instances { c.page } else { 0 }]),
        );
        self.phase2_call_data
            .extend(filtered.iter().map(|c| [0, 1, c.first, 0, 0]));
        debug_assert_eq!(self.phase2_call_data.len() as u64, phase2_calls);
        if phase2_calls > 0 {
            uploads.buffer(
                encoder,
                &self.phase2_calls,
                0,
                bytemuck::cast_slice(&self.phase2_call_data),
            );
        }
        let ranges_at = |first: u64, count: u64| {
            wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: &self.ranges,
                offset: first * 16,
                size: wgpu::BufferSize::new(count * 16),
            })
        };
        if let (Some(phase2), Some(&(_, first, count))) = (
            phase2,
            self.segments.iter().find(|(s, ..)| *s == Source::Seen),
        ) {
            let buffers = [&self.ranges, &self.indices, phase2, &self.phase2_calls];
            if !self
                .phase2_group
                .as_ref()
                .is_some_and(|cached| cached.key.matches(first, count, buffers))
            {
                let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Flatten phase 2 section draws"),
                    layout: &self.seen_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: ranges_at(first, count),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: self.indices.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: phase2.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 4,
                            resource: self.phase2_calls.as_entire_binding(),
                        },
                    ],
                });
                self.phase2_group = Some(CachedGroup {
                    key: BindingKey {
                        first,
                        count,
                        buffers: buffers.map(|b| b.clone()),
                    },
                    group,
                });
            }
        } else {
            self.phase2_group = None;
        }
        let mut groups = 0;
        for &(source, first, count) in &self.segments {
            let sorted = match source {
                Source::Quads => None,
                Source::Seen | Source::Shadow(_) => continue,
                Source::Sorted(page) => Some(sorted_page(page)),
            };
            let buffers = [
                &self.ranges,
                sorted.as_ref().unwrap_or(&self.empty),
                &self.indices,
            ];
            if self
                .groups
                .get(groups)
                .is_none_or(|cached| !cached.key.matches(first, count, buffers))
            {
                let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Flatten section draws"),
                    layout: &self.compute_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: ranges_at(first, count),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: buffers[1].as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: self.indices.as_entire_binding(),
                        },
                    ],
                });
                let cached = CachedGroup {
                    key: BindingKey {
                        first,
                        count,
                        buffers: buffers.map(|b| b.clone()),
                    },
                    group,
                };
                if groups < self.groups.len() {
                    self.groups[groups] = cached;
                } else {
                    self.groups.push(cached);
                }
            }
            groups += 1;
        }
        self.groups.truncate(groups);
        if let Some((arena, view)) = shadow {
            self.prepare_shadow(device, encoder, uploads, arena, view);
        } else {
            self.shadow_groups.clear();
        }
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("Flatten section draws"),
            timestamp_writes: timing.and_then(|t| t.compute_writes("Flatten")),
        });
        pass.set_pipeline(&self.flatten);
        for cached in &self.groups {
            let count = cached.key.count as u32;
            pass.set_bind_group(0, &cached.group, &[]);
            pass.dispatch_workgroups(count.min(GROUP_LIMIT), count.div_ceil(GROUP_LIMIT), 1);
        }
        drop(pass);
        true
    }
    /// Gives every page table its bind group (`bind_page`): its blocks, the origins and, for
    /// a page of an arena, that page (`arena`, by page key) for the draws to read.
    /// Before each frame's draws, flat or not: the per-section solid draws bind the groups too
    /// (`page_group`), and a page that grew is another buffer.
    pub fn bind_pages<'a>(
        &mut self,
        device: &wgpu::Device,
        arena: impl Fn(u32) -> Option<&'a wgpu::Buffer>,
    ) {
        for (key, slot) in self.pages.iter_mut().enumerate() {
            let Some(table) = slot else {
                continue;
            };
            let page = arena(key as u32);
            if table.group.is_some() && table.arena.as_ref() == page {
                continue;
            }
            table.arena = page.cloned();
            table.group = Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Flat section draws"),
                layout: &self.draw_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: table.blocks.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: self.origins.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: ARENA_BINDING,
                        resource: page.unwrap_or(&self.empty).as_entire_binding(),
                    },
                ],
            }));
        }
    }
    /// Binds `looks`' group of each page with it from now on (none: no looks).
    pub fn bind_looks(&mut self, looks: Option<&super::looks::LookGroups>) {
        match looks {
            None => {
                if self.looks_state.is_some() {
                    self.looks.clear();
                    self.looks_state = None;
                }
            }
            Some(looks) => {
                let state = (looks.generation(), self.pages.len());
                if self.looks_state == Some(state) {
                    return;
                }
                self.looks.clear();
                let keys = 0..self.pages.len() as u32;
                self.looks.extend(keys.map(|k| looks.get(k).clone()));
                self.looks_state = Some(state);
            }
        }
    }
    /// The bind group of the page with key `page` (`bind_pages`), which the draws read
    /// their vertices through.
    pub fn page_group(&self, page: u32) -> Option<&wgpu::BindGroup> {
        self.pages.get(page as usize)?.as_ref()?.group.as_ref()
    }
    /// After occlusion culling's test: copies the phase 2 draws it saw.
    pub fn flatten_phase2(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        timing: Option<&mut super::pack_timing::PassTiming>,
    ) {
        let Some(cached) = &self.phase2_group else {
            return;
        };
        let count = cached.key.count as u32;
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("Flatten phase 2 section draws"),
            timestamp_writes: timing.and_then(|t| t.compute_writes("Flatten phase 2")),
        });
        pass.set_pipeline(&self.flatten_seen);
        pass.set_bind_group(0, &cached.group, &[]);
        pass.dispatch_workgroups(count.min(GROUP_LIMIT), count.div_ceil(GROUP_LIMIT), 1);
    }

    /// The camera's translucent calls.
    pub fn translucent_calls(&self) -> &[Call] {
        &self.calls[self.solid_calls..self.shadow_calls[0]]
    }
    /// The shadow camera's translucent calls.
    pub fn shadow_translucent_calls(&self) -> &[Call] {
        &self.calls[self.shadow_calls[2]..self.marks[3]]
    }
    /// World view `k`'s solid and translucent calls.
    pub fn view_calls(&self, k: usize) -> [&[Call]; 2] {
        let end = self.marks.get(5 + 2 * k).map_or(self.calls.len(), |&m| m);
        let [solid, translucent] = [self.marks[3 + 2 * k], self.marks[4 + 2 * k]];
        [
            &self.calls[solid..translucent],
            &self.calls[translucent..end],
        ]
    }

    /// Draws `calls` with a flat pipeline set and `vertices` giving each
    /// page's vertex buffer.
    pub fn draw<'a>(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        calls: &[Call],
        vertices: impl Fn(u32) -> wgpu::BufferSlice<'a>,
    ) {
        self.draw_with(pass, calls, vertices, |_, _| {});
    }
    /// `draw`, calling `page` before each run of calls from one arena page (a shader pack binds
    /// that page's vertices for reading).
    pub fn draw_with<'a>(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        calls: &[Call],
        vertices: impl Fn(u32) -> wgpu::BufferSlice<'a>,
        page: impl Fn(&mut wgpu::RenderPass<'_>, u32),
    ) {
        pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
        for call in calls {
            self.bind_page(pass, call.page, &vertices);
            page(pass, call.page);
            self.draw_call(pass, call, 0..1);
        }
    }
    /// Draws one call: its run of the index list or, drawing directly, its sections' ranges.
    fn draw_call(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        call: &Call,
        instances: std::ops::Range<u32>,
    ) {
        let Some(quads) = &self.direct_quads else {
            pass.draw_indexed(call.first..call.first + call.count, 0, instances);
            return;
        };
        let mut bound = None;
        for d in direct_draws(&self.direct_data, call) {
            if bound != Some(d.sorted) {
                let indices = d.sorted.map_or(quads, |page| {
                    let sorted = self.direct_sorted.iter().find(|(p, _)| *p == page);
                    &sorted.expect("a sorted page of this frame").1
                });
                pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
                bound = Some(d.sorted);
            }
            pass.draw_indexed(d.first..d.first + d.count, d.base as i32, instances.clone());
        }
    }
    /// `draw`, each call as the instance its page key names: the visibility buffer's ID
    /// pass (`visbuffer`) tells the pages apart by it.
    pub(super) fn draw_paged<'a>(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        calls: &[Call],
        vertices: impl Fn(u32) -> wgpu::BufferSlice<'a>,
    ) {
        pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
        for call in calls {
            self.bind_page(pass, call.page, &vertices);
            self.draw_call(pass, call, call.page..call.page + 1);
        }
    }
    /// Bytes of its buffers: the index list, ranges, origins and block tables.
    pub fn bytes(&self) -> u64 {
        let tables: u64 = self.pages.iter().flatten().map(|t| t.blocks.size()).sum();
        self.indices.size()
            + self.ranges.size()
            + self.origins.size()
            + self.phase2_calls.size()
            + tables
    }
    /// The origins by section id, which the visibility buffer's resolve (`visbuffer`) reads
    /// in its fragment shader.
    pub(super) fn origins(&self) -> &wgpu::Buffer {
        &self.origins
    }
    /// The block table of the section arena's page `page` (`blocks_per_page` entries), which
    /// the visibility buffer copies into its table of every page.
    pub(super) fn block_table(&self, page: u32) -> Option<&wgpu::Buffer> {
        Some(&self.pages.get(page as usize)?.as_ref()?.blocks)
    }
    /// Monotonic generation counter for `page`'s block table, bumped on every `Flat::place`.
    pub(super) fn block_table_generation(&self, page: u32) -> Option<u64> {
        Some(self.pages.get(page as usize)?.as_ref()?.generation)
    }
    pub(super) fn blocks_per_page(&self) -> u64 {
        self.blocks_per_page
    }
    /// Draws `calls` without their index buffer, `instances` times: a shader pack's geometry
    /// stage reads the indices itself (`hz_indices`) and stands for one emitted triangle per
    /// instance.
    pub fn draw_geometry<'a>(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        calls: &[Call],
        vertices: impl Fn(u32) -> wgpu::BufferSlice<'a>,
        page: impl Fn(&mut wgpu::RenderPass<'_>, u32),
        instances: u32,
    ) {
        for call in calls {
            self.bind_page(pass, call.page, &vertices);
            page(pass, call.page);
            pass.draw(call.first..call.first + call.count, 0..instances);
        }
    }
    /// Draws phase 2's `calls` (`calls[phase1_calls..solid_calls]` counted from 0), as
    /// `flatten_phase2` left them.
    pub fn draw_phase2<'a>(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        calls: std::ops::Range<usize>,
        vertices: impl Fn(u32) -> wgpu::BufferSlice<'a>,
    ) {
        let first = self.phase1_calls + calls.start;
        self.draw_indirect(
            pass,
            &self.calls[first..self.phase1_calls + calls.end],
            calls.start,
            vertices,
        );
    }

    // The camera's phase 2 calls and the filtered shadow calls share a buffer.
    fn draw_indirect<'a>(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        calls: &[Call],
        offset: usize,
        vertices: impl Fn(u32) -> wgpu::BufferSlice<'a>,
    ) {
        pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
        for (k, call) in calls.iter().enumerate() {
            self.bind_page(pass, call.page, &vertices);
            pass.draw_indexed_indirect(&self.phase2_calls, (offset + k) as u64 * 20);
        }
    }
    fn bind_page<'a>(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        page: u32,
        vertices: &impl Fn(u32) -> wgpu::BufferSlice<'a>,
    ) {
        let table = self.pages[page as usize]
            .as_ref()
            .and_then(|t| t.group.as_ref())
            .expect("prepared page");
        pass.set_vertex_buffer(0, vertices(page));
        pass.set_bind_group(1, table, &[]);
        if let Some(looks) = self.looks.get(page as usize) {
            pass.set_bind_group(super::looks::GROUP, looks, &[]);
        }
    }
    /// A `Flat` whose pipelines draw nothing, for tests of its buffers and of
    /// `Visbuffer`'s sizes.
    #[cfg(test)]
    pub(super) fn test_flat(
        device: &wgpu::Device,
        terrain_layout: &wgpu::BindGroupLayout,
        page_vertices: u64,
        indirect_execution: bool,
    ) -> Option<Self> {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Flat test pipelines"),
            source: wgpu::ShaderSource::Wgsl(
                "@vertex fn vs() -> @builtin(position) vec4<f32> { return vec4<f32>(0.0); }
                 @fragment fn fs() -> @location(0) vec4<f32> { return vec4<f32>(0.0); }"
                    .into(),
            ),
        });
        let pipeline = |layout: &wgpu::PipelineLayout,
                        label: &str,
                        _: &str,
                        _: &str,
                        _: Option<wgpu::BlendState>,
                        _: Option<wgpu::Face>,
                        _: bool| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::TextureFormat::Rgba8Unorm.into())],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let pipeline_ref = &pipeline;
        let solid =
            |layout: &wgpu::PipelineLayout, label: &str, _: &str, _: &str, _: wgpu::Face| {
                SolidPipeline {
                    plain: pipeline_ref(layout, label, "", "", None, None, true),
                    hdr: None,
                    msaa: None,
                }
            };
        Self::new(
            device,
            terrain_layout,
            page_vertices,
            0,
            indirect_execution,
            pipeline_ref,
            solid,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_upload_follows_the_view_and_the_last_instance_of_each_id() {
        let near = [16.0, -8.0, 0.0, 1.0 / 32768.0];
        let caster = [32.0, -8.0, 0.0, 1.0 / 32.0_f32];
        let mut backing = caster;
        backing[3] = f32::from_bits(caster[3].to_bits() | 2);
        let other = [48.0, -8.0, 0.0, 1.0 / 32.0];
        let mut data = Vec::new();
        let view = [(1, near), (3, caster)];
        assert_eq!(update_origins(&mut data, 5, view.into_iter()), 0..5);
        assert!(update_origins(&mut data, 5, view.into_iter().rev()).is_empty());

        // The visible tile overrides the shadow caster. Turning away from id 1
        // doesn't require clearing it until a mesh pass needs inactive ids zero.
        let mut seen = Vec::new();
        let visible = [(3, backing)];
        let shadow = [(3, caster), (4, other)];
        let mut tiles = || {
            let origins = tile_origins(&visible, &shadow, &mut seen, |&row| Some(row));
            update_origins(&mut data, 5, origins)
        };
        assert_eq!(tiles(), 3..5);
        assert!(tiles().is_empty());
        assert_eq!(&data[3..], &[backing, other]);
        let moved = [15.875, -8.0, 0.0, 1.0 / 32768.0];
        let changed = [(4, caster), (1, moved), (3, backing)];
        let upload = update_origins(&mut data, 5, changed.into_iter());
        assert_eq!(upload, 1..5);
        assert_eq!(&data[upload], &[moved, [0.0; 4], backing, caster]);

        // An invalidated table must replace every slot, including unseen ids.
        data.clear();
        let upload = update_origins(&mut data, 5, [(1, moved)].into_iter());
        assert_eq!(upload, 0..5);
        assert_eq!(
            &data[upload],
            &[[0.0; 4], moved, [0.0; 4], [0.0; 4], [0.0; 4]]
        );
    }

    #[test]
    fn adreno_draws_flat_under_dx12_only() {
        let mut info = wgpu::AdapterInfo {
            name: "Qualcomm(R) Adreno(TM) X1-45 GPU".into(),
            vendor: 0x4d4f_4351,
            device: 0,
            device_type: wgpu::DeviceType::IntegratedGpu,
            device_pci_bus_id: String::new(),
            driver: "31.0.128.0".into(),
            driver_info: String::new(),
            backend: wgpu::Backend::Dx12,
            subgroup_min_size: 0,
            subgroup_max_size: 0,
            transient_saves_memory: None,
            limit_bucket: None,
        };
        assert!(is_adreno_dx12(&info));
        info.backend = wgpu::Backend::Vulkan;
        assert!(!is_adreno_dx12(&info));
        info.backend = wgpu::Backend::Dx12;
        info.vendor = 0x10de;
        assert!(!is_adreno_dx12(&info));
    }

    #[test]
    fn intel_vulkan_detection_preserves_workaround_on_older_mesa_and_allows_modern_raptor_lake() {
        let mut info = wgpu::AdapterInfo {
            name: "Intel(R) Iris(R) Xe Graphics (RPL-U)".into(),
            vendor: 0x8086,
            device: 0xa7a1,
            device_type: wgpu::DeviceType::IntegratedGpu,
            device_pci_bus_id: String::new(),
            driver: "Intel open-source Mesa driver".into(),
            driver_info: "Mesa 26.0.8-1ubuntu0.3".into(),
            backend: wgpu::Backend::Vulkan,
            subgroup_min_size: 0,
            subgroup_max_size: 0,
            transient_saves_memory: None,
            limit_bucket: None,
        };
        for (driver_info, broken) in [
            ("Mesa 26.0.8-1ubuntu0.3", false),
            ("Mesa 26.0.8", false),
            ("Mesa 26.1.0", false),
            ("Mesa 27.0.0", false),
            ("Mesa 25.2.0", true),
            ("Mesa 26.0.0", true),
            ("Mesa 26.0.7", true),
            ("Mesa 26.0.8-devel", true),
            ("Mesa 27.0.0-rc1", true),
            ("Mesa 27.0.0-devel (git-abcdef)", true),
            ("Mesa 26", true),
            ("Mesa 26.0.8.1", true),
            ("Mesa unknown", true),
            ("26.0.8", true),
            ("", true),
        ] {
            info.driver_info = driver_info.into();
            assert_eq!(is_broken_intel_vulkan(&info), broken, "{driver_info}");
        }

        // PCI identification and the name fallback both allow the tested family.
        info.driver_info = "Mesa 26.0.8".into();
        info.device = 0;
        assert!(!is_broken_intel_vulkan(&info));
        info.name = "Intel Graphics".into();
        info.device = 0xa7a1;
        assert!(!is_broken_intel_vulkan(&info));

        // Earlier families keep their workaround even with a modern Mesa release.
        for (device, name) in [
            (0x8a52, "Intel Ice Lake"),
            (0x4e55, "Intel(R) UHD Graphics (JSL)"),
            (0x4e61, "Intel UHD Graphics"),
            (0x4e71, "JasperLake [UHD Graphics]"),
            (0x9a49, "Intel Tiger Lake"),
            (0x4c8a, "Intel Rocket Lake"),
            (0x46a8, "Intel Alder Lake"),
        ] {
            info.device = device;
            info.name = name.into();
            assert!(is_broken_intel_vulkan(&info), "{name}");
        }
        // Jasper Lake by name alone too, with no PCI device id reported.
        info.device = 0;
        info.name = "Intel(R) UHD Graphics (JSL)".into();
        assert!(is_broken_intel_vulkan(&info));
        // A Mesa-looking version cannot turn on this workaround for other backends/vendors.
        info.backend = wgpu::Backend::Dx12;
        assert!(!is_broken_intel_vulkan(&info));
        info.backend = wgpu::Backend::Vulkan;
        info.vendor = 0x10de;
        assert!(!is_broken_intel_vulkan(&info));
    }

    /// #19080: Jasper Lake flickers with indirect first-instance draws, so
    /// vanilla terrain must take the flat path there at any section count.
    #[test]
    fn jasper_lake_draws_vanilla_terrain_flat() {
        let info = wgpu::AdapterInfo {
            name: "Intel(R) UHD Graphics (JSL)".into(),
            vendor: 0x8086,
            device: 0x4e55,
            device_type: wgpu::DeviceType::IntegratedGpu,
            device_pci_bus_id: String::new(),
            driver: "Intel open-source Mesa driver".into(),
            driver_info: "Mesa 26.0.8".into(),
            backend: wgpu::Backend::Vulkan,
            subgroup_min_size: 0,
            subgroup_max_size: 0,
            transient_saves_memory: None,
            limit_bucket: None,
        };
        assert!(is_broken_intel_vulkan(&info));
        assert!(for_vanilla(&info));
    }

    /// Draws as `render` writes them: solid (page, quads at a base vertex)
    /// first, then translucent (page, sorted page, count, first sorted index,
    /// base vertex).
    fn sample() -> (Vec<[u32; 5]>, Vec<(u32, Option<u32>)>, usize) {
        let draws = vec![
            [6 * 3, 1, 0, 0, 0],
            [6 * 2, 1, 0, 512, 1],
            [6, 1, 0, 256, 2],
            [6 * 4, 1, 0, 1024, 3],
            [6 * 2, 1, 6, 768, 1],
            [6, 1, 0, 40, 0],
        ];
        let pages = vec![
            (0, None),
            (0, None),
            (1, None),
            (0, None),
            (0, Some(0)),
            (0, Some(1)),
        ];
        (draws, pages, 4)
    }

    #[derive(Default)]
    struct PlanBuffers {
        calls: Vec<Call>,
        ranges: Vec<Range>,
        segments: Vec<(Source, u64, u64)>,
        by_source: Vec<(Source, Vec<Range>)>,
    }

    impl PlanBuffers {
        fn plan(
            &mut self,
            draws: &[[u32; 5]],
            pages: &[(u32, Option<u32>)],
            phase1: usize,
            solid: usize,
            align: u64,
        ) -> Plan {
            plan(
                draws,
                pages,
                phase1,
                solid,
                [draws.len(); MARKS],
                [draws.len(), 0, solid],
                0..0,
                false,
                align,
                |page, _| page,
                &mut self.calls,
                &mut self.ranges,
                &mut self.segments,
                &mut self.by_source,
            )
        }
    }

    #[test]
    fn flat_indices_shrink_only_after_sustained_low_use() {
        let mut usage = IndexUsage::default();
        let big = 8 * MIN_INDICES;
        for _ in 1..INDEX_WINDOW {
            assert_eq!(usage.shrink(big, MIN_INDICES), None);
        }
        // A brief return to the old view keeps the whole window's room.
        assert_eq!(usage.shrink(big, big), None);
        assert_eq!(usage.shrink(big, big), None);
        for _ in 1..INDEX_WINDOW {
            assert_eq!(usage.shrink(big, MIN_INDICES), None);
        }
        assert_eq!(usage.shrink(big, 2 * MIN_INDICES), None);
        for _ in 2..INDEX_WINDOW {
            assert_eq!(usage.shrink(big, MIN_INDICES / 2), None);
        }
        // Leave headroom above the window's peak, even on a much smaller last frame.
        assert_eq!(usage.shrink(big, MIN_INDICES / 2), Some(4 * MIN_INDICES));
        // A refused replacement keeps the old capacity and waits before trying again.
        for _ in 1..INDEX_WINDOW {
            assert_eq!(usage.shrink(big, 6), None);
        }
        assert_eq!(usage.shrink(big, 6), Some(MIN_INDICES));
        for _ in 0..INDEX_WINDOW {
            assert_eq!(usage.shrink(MIN_INDICES, 6), None);
        }
    }

    #[test]
    fn plan_draws_runs_of_a_page_in_order() {
        let (draws, pages, solid) = sample();
        let mut buffers = PlanBuffers::default();
        let Plan {
            phase1_calls,
            solid_calls,
            total,
            ..
        } = buffers.plan(&draws, &pages, solid, solid, 4);
        assert_eq!(total, 6 * 13);
        assert_eq!(phase1_calls, solid_calls);
        let call = |page, first, count| Call { page, first, count };
        // Pages 0, 0 | 1 | 0, then translucent 0, 0 (never merged with solid).
        assert_eq!(
            buffers.calls,
            [
                call(0, 0, 30),
                call(1, 30, 6),
                call(0, 36, 24),
                call(0, 60, 18)
            ]
        );
        assert_eq!(solid_calls, 3);
        // Solid ranges, then each sorted page's, every group padded to 4.
        assert_eq!(
            buffers.segments,
            [
                (Source::Quads, 0, 4),
                (Source::Sorted(0), 4, 1),
                (Source::Sorted(1), 8, 1)
            ]
        );
        assert_eq!(buffers.ranges[3], [24, QUADS, 1024, 36]);
        assert_eq!(buffers.ranges[4], [12, 6, 768, 60]);
        assert_eq!(buffers.ranges[8], [6, 0, 40, 72]);
        assert_eq!(buffers.ranges.len(), 12);
    }

    #[test]
    fn plan_routes_unsorted_translucent_to_quads_without_sorted_buffer() {
        let draws = [
            [6, 1, 0, 0, 0],   // solid on page 0
            [12, 1, 0, 64, 1], // coplanar translucent on translucent page 0
            [6, 1, 18, 80, 2], // sorted translucent on translucent page 0, sorted page 0
        ];
        let pages = [
            (0, None),
            (0, Some(super::super::UNSORTED_TRANSLUCENT_INDEX)),
            (0, Some(0)),
        ];
        let (mut calls, mut ranges, mut segments, mut by_source) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let planned = plan(
            &draws,
            &pages,
            1,
            1,
            [draws.len(); MARKS],
            [draws.len(), 0, 1],
            0..0,
            false,
            4,
            |page, sorted| match sorted {
                Some(_) => page + TRANSLUCENT_KEYS,
                None => page,
            },
            &mut calls,
            &mut ranges,
            &mut segments,
            &mut by_source,
        );
        assert_eq!(planned.total, 24);
        assert_eq!(planned.solid_calls, 1);
        // Both translucent draws share the translucent page key and merge into one call.
        assert_eq!(
            calls,
            [
                Call {
                    page: 0,
                    first: 0,
                    count: 6,
                },
                Call {
                    page: TRANSLUCENT_KEYS,
                    first: 6,
                    count: 18,
                },
            ]
        );
        // Coplanar translucent uses Source::Quads (never Source::Sorted(UNSORTED_TRANSLUCENT_INDEX)).
        assert_eq!(segments, [(Source::Quads, 0, 2), (Source::Sorted(0), 4, 1)]);
        assert_eq!(ranges[0], [6, QUADS, 0, 0]);
        assert_eq!(ranges[1], [12, QUADS, 64, 6]);
        assert_eq!(ranges[4], [6, 18, 80, 18]);
    }

    /// Metal's opaque pass draws the lists before `passes[0]`, its cutout
    /// pass those from `passes[1]`: each bound starts a call of its own,
    /// though its page goes on.
    #[test]
    fn plan_splits_calls_where_the_solid_passes_end_and_begin() {
        let (draws, pages, solid) = sample();
        let (mut calls, mut ranges, mut segments, mut by_source) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let plan = plan(
            &draws,
            &pages,
            solid,
            solid,
            [draws.len(); MARKS],
            [3, 1, solid],
            0..0,
            false,
            4,
            |page, _| page,
            &mut calls,
            &mut ranges,
            &mut segments,
            &mut by_source,
        );
        assert_eq!((plan.pass_calls, plan.solid_calls), ([3, 1, 4], 4));
        let call = |page, first, count| Call { page, first, count };
        assert_eq!(
            calls,
            [
                call(0, 0, 18),
                call(0, 18, 12),
                call(1, 30, 6),
                call(0, 36, 24),
                call(0, 60, 18)
            ]
        );
    }

    /// A shader pack's shadow draws follow the camera's, and a world view's follow them, in
    /// calls of their own even from the same page: solid ones, then translucent ones.
    #[test]
    fn plan_gives_the_shadow_and_view_lists_calls_of_their_own() {
        let (mut draws, mut pages, solid) = sample();
        let camera = draws.len();
        draws.extend([[6, 1, 0, 40, 6], [6 * 2, 1, 0, 64, 7], [6, 1, 6, 80, 7]]);
        draws.extend([[6, 1, 0, 88, 8], [6, 1, 12, 90, 8]]);
        pages.extend([(0, None), (0, None), (0, Some(0)), (0, None), (0, Some(0))]);
        let (mut calls, mut ranges, mut segments, mut by_source) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let mut marks = [usize::MAX; MARKS];
        marks[..5].copy_from_slice(&[camera, camera + 1, camera + 2, camera + 3, camera + 4]);
        let plan = plan(
            &draws,
            &pages,
            solid,
            solid,
            marks,
            [camera, 0, solid],
            0..0,
            false,
            4,
            |page, _| page,
            &mut calls,
            &mut ranges,
            &mut segments,
            &mut by_source,
        );
        assert_eq!(plan.solid_calls, 3);
        // the views not asked for start at the end
        assert_eq!(
            plan.marks,
            [
                4, 5, 6, 7, 8, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9
            ]
        );
        let call = |page, first, count| Call { page, first, count };
        assert_eq!(
            &calls[3..],
            [
                call(0, 60, 18),
                call(0, 78, 6),
                call(0, 84, 12),
                call(0, 96, 6),
                call(0, 102, 6),
                call(0, 108, 6)
            ]
        );
        assert_eq!(plan.total, 6 * 19);
    }

    #[test]
    fn shadow_chunks_use_their_page_and_follow_the_camera_calls() {
        let mut buffers = PlanBuffers::default();
        // A phase 1 draw, a phase 2 draw, translucent terrain, two opaque
        // casters, a cutout caster, a translucent shadow and a world view.
        let draws = [1, 1, 1, 513, 1, 3, 1, 1].map(|n| [6 * n, 1, 0, 0, 0]);
        let mut pages = [(0, None); 8];
        pages[2].1 = Some(0);
        pages[5].0 = 1;
        pages[6].1 = Some(0);
        let mut marks = [usize::MAX; MARKS];
        marks[..4].copy_from_slice(&[3, 5, 6, 7]);
        let planned = plan(
            &draws,
            &pages,
            1,
            2,
            marks,
            [1, 1, 2],
            0..0,
            true,
            4,
            |page, _| page,
            &mut buffers.calls,
            &mut buffers.ranges,
            &mut buffers.segments,
            &mut buffers.by_source,
        );
        assert_eq!(planned.total, 522 * 6);
        assert_eq!(&planned.marks[..4], &[3, 4, 5, 6]);
        let ranges = |page| {
            let (_, first, count) = *buffers
                .segments
                .iter()
                .find(|(s, ..)| *s == Source::Shadow(page))
                .unwrap();
            &buffers.ranges[first as usize..(first + count) as usize]
        };
        assert_eq!(
            ranges(0),
            &[
                [256, 0, 0, 1],
                [256, 256, 0, 1],
                [1, 512, 0, 1],
                [1, 0, 0, 1]
            ]
        );
        assert_eq!(ranges(1), &[[3, 0, 0, 2]]);
        assert_eq!(buffers.calls[3].first, 18);
        assert_eq!(buffers.calls[4].first, 18 + 514 * 6);
    }

    /// The shadow camera's solid draws a shader pack draws indirectly (`skip`) get no indices
    /// and no calls: the list packs every other draw's as before, and the shadow's translucent
    /// calls and the view's begin where its solid ones would have.
    #[test]
    fn plan_leaves_out_the_draws_drawn_indirectly() {
        let (mut draws, mut pages, solid) = sample();
        let camera = draws.len();
        draws.extend([[6, 1, 0, 40, 6], [6 * 2, 1, 0, 64, 7], [6, 1, 6, 80, 7]]);
        draws.extend([[6, 1, 0, 88, 8], [6, 1, 12, 90, 8]]);
        pages.extend([(0, None), (0, None), (0, Some(0)), (0, None), (0, Some(0))]);
        let (mut calls, mut ranges, mut segments, mut by_source) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let mut marks = [usize::MAX; MARKS];
        marks[..5].copy_from_slice(&[camera, camera + 1, camera + 2, camera + 3, camera + 4]);
        let plan = plan(
            &draws,
            &pages,
            solid,
            solid,
            marks,
            [camera, 0, solid],
            camera..camera + 2,
            false,
            4,
            |page, _| page,
            &mut calls,
            &mut ranges,
            &mut segments,
            &mut by_source,
        );
        // The two left out held 18 indices.
        assert_eq!(plan.total, 6 * 16);
        assert_eq!(&plan.marks[..5], [4, 4, 4, 5, 6]);
        let call = |page, first, count| Call { page, first, count };
        assert_eq!(
            &calls[3..],
            [
                call(0, 60, 18),
                call(0, 78, 6),
                call(0, 84, 6),
                call(0, 90, 6)
            ]
        );
        // The camera's four solid ranges and the view's: none at the left-out base vertices.
        assert_eq!(segments[0], (Source::Quads, 0, 5));
        assert_eq!(ranges[4], [6, QUADS, 88, 84]);
        assert!(ranges[..5].iter().all(|r| r[2] != 40 && r[2] != 64));
    }

    /// Phase 2's draws (here the third and fourth) get calls of their own,
    /// each with room for all of its draws, and ranges naming their draw
    /// and call in phase 2.
    #[test]
    fn plan_gives_phase_2_calls_of_its_own() {
        let (draws, pages, solid) = sample();
        let mut buffers = PlanBuffers::default();
        let plan = buffers.plan(&draws, &pages, 2, solid, 4);
        assert_eq!(
            plan,
            Plan {
                phase1_calls: 1,
                solid_calls: 3,
                marks: [4; MARKS],
                pass_calls: [1, 0, 3],
                total: 6 * 13
            }
        );
        let call = |page, first, count| Call { page, first, count };
        // Phase 1: page 0 | phase 2: page 1, page 0 | translucent: page 0.
        assert_eq!(
            buffers.calls,
            [
                call(0, 0, 30),
                call(1, 30, 6),
                call(0, 36, 24),
                call(0, 60, 18)
            ]
        );
        assert_eq!(buffers.segments[1], (Source::Seen, 4, 2));
        assert_eq!(buffers.ranges[4], [6, 0, 256, 0]);
        assert_eq!(buffers.ranges[5], [24, 1, 1024, 1]);
    }

    /// The water mirror, drawn before occlusion culling's test, gets phase 2's draws whole: as
    /// quads after every index `plan` laid out, in calls of their own by page, in a segment of
    /// their own; draws drawn indirectly stay out.
    #[test]
    fn mirror_plan_copies_phase_2_whole_after_the_list() {
        let (draws, pages, solid) = sample();
        let mut buffers = PlanBuffers::default();
        let plan = buffers.plan(&draws, &pages, 2, solid, 4);
        let (planned_calls, planned_segments) = (buffers.calls.clone(), buffers.segments.len());
        let first = buffers.ranges.len();
        assert_eq!(first % 4, 0);
        let mut mirror = Vec::new();
        let total = mirror_plan(
            &draws,
            &pages,
            2..solid,
            &(0..0),
            &|_| true,
            plan.total,
            4,
            &mut mirror,
            &mut buffers.ranges,
            &mut buffers.segments,
        );
        let call = |page, first, count| Call { page, first, count };
        assert_eq!(mirror, [call(1, 78, 6), call(0, 84, 24)]);
        assert_eq!(total, 78 + 30);
        assert_eq!(buffers.ranges[first], [6, QUADS, 256, 78]);
        assert_eq!(buffers.ranges[first + 1], [24, QUADS, 1024, 84]);
        assert_eq!(buffers.ranges.len() % 4, 0);
        assert_eq!(
            buffers.segments[planned_segments..],
            [(Source::Quads, first as u64, 2)]
        );
        // The camera's own calls are as `plan` left them.
        assert_eq!(buffers.calls, planned_calls);

        let mut skipped = Vec::new();
        let total = mirror_plan(
            &draws,
            &pages,
            2..solid,
            &(2..3),
            &|_| true,
            plan.total,
            4,
            &mut skipped,
            &mut buffers.ranges,
            &mut buffers.segments,
        );
        assert_eq!((skipped, total), (vec![call(0, 78, 24)], 78 + 24));

        // A section `keep` turns down (by the draw's first instance, here 3) is left out too.
        let mut kept = Vec::new();
        let total = mirror_plan(
            &draws,
            &pages,
            2..solid,
            &(0..0),
            &|section| section != 3,
            plan.total,
            4,
            &mut kept,
            &mut buffers.ranges,
            &mut buffers.segments,
        );
        assert_eq!((kept, total), (vec![call(1, 78, 6)], 78 + 6));
    }

    /// Direct draws read the indices `flatten` would have copied, in the same order: each
    /// call's draws cover its run of the list exactly.
    #[test]
    fn direct_draws_read_the_indices_of_the_list() {
        let (draws, pages, solid) = sample();
        let mut buffers = PlanBuffers::default();
        for phase1 in [solid, 2] {
            let plan = buffers.plan(&draws, &pages, phase1, solid, 4);
            let mut direct = Vec::new();
            direct_plan(&buffers.ranges, &buffers.segments, &mut direct);
            let mut drawn = Vec::new();
            for (c, call) in buffers.calls.iter().enumerate() {
                if (plan.phase1_calls..plan.solid_calls).contains(&c) {
                    // Phase 2 is drawn from the list alone.
                    assert!(direct_draws(&direct, call).is_empty());
                    continue;
                }
                let mut at = call.first;
                for d in direct_draws(&direct, call) {
                    assert_eq!(d.at, at);
                    at += d.count;
                    drawn.push((d.count, d.sorted, d.first, d.base));
                }
                assert_eq!(at, call.first + call.count);
            }
            let expected: Vec<_> = (0..draws.len())
                .filter(|i| !(phase1..solid).contains(i))
                .map(|i| {
                    let (d, sorted) = (draws[i], pages[i].1);
                    (d[0], sorted, if sorted.is_some() { d[2] } else { 0 }, d[3])
                })
                .collect();
            assert_eq!(drawn, expected);
        }
    }

    #[test]
    fn only_metal_without_indirect_draws_draws_directly() {
        if std::env::var_os("HORIZON_FLAT_DIRECT").is_some() {
            return;
        }
        let mut info =
            wgpu::AdapterInfo::new(wgpu::DeviceType::IntegratedGpu, wgpu::Backend::Metal);
        assert!(draws_direct(&info, false));
        assert!(!draws_direct(&info, true));
        info.backend = wgpu::Backend::Vulkan;
        assert!(!draws_direct(&info, false));
    }

    #[test]
    fn terrain_uses_per_section_draws_when_flatten_pipelines_are_refused() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some(adapter) = crate::gfx::test_gpu::adapter() else {
            return;
        };
        // First pass needs three storage buffers, second pass needs four.
        // Limit a real device to exercise the same optional setup failure.
        let Some((device, queue)) = crate::gfx::test_gpu::request_device(
            &adapter,
            &wgpu::DeviceDescriptor {
                required_limits: wgpu::Limits {
                    max_storage_buffers_per_shader_stage: 3,
                    max_storage_buffers_in_vertex_stage: 3,
                    max_storage_buffers_in_fragment_stage: 3,
                    ..wgpu::Limits::downlevel_defaults()
                },
                ..Default::default()
            },
        ) else {
            return;
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[],
        });
        assert!(
            Flat::new(
                &device,
                &layout,
                GRAIN,
                0,
                false,
                |_, _, _, _, _, _, _| panic!("flatten failed before drawing pipelines"),
                |_, _, _, _, _| panic!("flatten failed before solid pipelines"),
            )
            .is_none()
        );
        queue.submit([device.create_command_encoder(&Default::default()).finish()]);
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let info = adapter.get_info();
        eprintln!(
            "flat pipeline fallback verified on {} ({:?})",
            info.name, info.backend
        );
    }

    /// The compute pass writes exactly the indices the per-section draws
    /// read: quads 0 1 2 0 2 3 for solid draws, sorted indices otherwise,
    /// plus the base vertex. With culling, phase 2's runs hold the indices
    /// of the draws the test saw, in order, and their calls count them.
    #[test]
    fn flatten_writes_the_indices_of_the_per_section_draws() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some(adapter) = crate::gfx::test_gpu::adapter() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let Some((device, queue)) =
            crate::gfx::test_gpu::request_device(&adapter, &Default::default())
        else {
            return;
        };
        use wgpu::util::DeviceExt;
        let (draws, pages, solid) = sample();
        let align = (u64::from(device.limits().min_storage_buffer_offset_alignment) / 16).max(1);
        let sorted: [Vec<u32>; 2] = [
            (0..32).map(|i| (i * 7) % 32).collect(),
            (0..8).rev().collect(),
        ];
        let indices = |d: &[u32; 5], sorted_page: Option<u32>| -> Vec<u32> {
            (0..d[0])
                .map(|k| {
                    d[3] + match sorted_page {
                        None => (k / 6) * 4 + [0, 1, 2, 0, 2, 3][(k % 6) as usize],
                        Some(p) => sorted[p as usize][(d[2] + k) as usize],
                    }
                })
                .collect()
        };
        let storage = |entries: &[u32], usage| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents: bytemuck::cast_slice(entries),
                usage: wgpu::BufferUsages::STORAGE | usage,
            })
        };
        let none = wgpu::BufferUsages::empty();
        let sorted_buffers = [
            storage(&sorted[0], none),
            storage(&sorted[1], none),
            storage(&[0; 4], none),
        ];
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(include_str!("flatten.wgsl").into()),
        });
        let pipeline = |entry| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: None,
                layout: None,
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let (flatten, flatten_seen) = (pipeline("flatten"), pipeline("flatten_seen"));
        let read_back = |buffer: &wgpu::Buffer, words: u64| -> Vec<u32> {
            let read = device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: words * 4,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let mut encoder = device.create_command_encoder(&Default::default());
            encoder.copy_buffer_to_buffer(buffer, 0, &read, 0, words * 4);
            queue.submit([encoder.finish()]);
            read.slice(..).map_async(wgpu::MapMode::Read, |_| {});
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            bytemuck::cast_slice(&read.slice(..).get_mapped_range().unwrap()).to_vec()
        };
        // Without culling, then with the third and fourth draws in phase 2,
        // of which the test saw only the fourth.
        for phase1 in [solid, 2] {
            let mut buffers = PlanBuffers::default();
            let plan = buffers.plan(&draws, &pages, phase1, solid, align);
            // Phase 2's draws as the test leaves them: instance counts of 0,
            // 1 where it saw the section.
            let mut phase2: Vec<[u32; 5]> = draws[phase1..solid]
                .iter()
                .map(|&[count, _, first, base, instance]| [count, 0, first, base, instance])
                .collect();
            if let Some(last) = phase2.last_mut() {
                last[1] = 1;
            }
            let phase2_calls: Vec<[u32; 5]> = buffers.calls[plan.phase1_calls..plan.solid_calls]
                .iter()
                .map(|c| [0, 1, c.first, 0, 0])
                .collect();
            let range_buffer = storage(bytemuck::cast_slice(&buffers.ranges), none);
            let phase2_buffer = storage(
                bytemuck::cast_slice(&[phase2.as_slice(), &[[0; 5]]].concat()),
                none,
            );
            let calls_buffer = storage(
                bytemuck::cast_slice(&[phase2_calls.as_slice(), &[[0; 5]]].concat()),
                wgpu::BufferUsages::COPY_SRC,
            );
            let out = storage(&vec![0; plan.total as usize], wgpu::BufferUsages::COPY_SRC);
            let mut encoder = device.create_command_encoder(&Default::default());
            {
                let mut pass = encoder.begin_compute_pass(&Default::default());
                for &(source, first, count) in &buffers.segments {
                    let ranges = wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &range_buffer,
                        offset: first * 16,
                        size: wgpu::BufferSize::new(count * 16),
                    });
                    let entry = |binding, resource| wgpu::BindGroupEntry { binding, resource };
                    let (pipeline, entries) = match source {
                        Source::Seen => (
                            &flatten_seen,
                            vec![
                                entry(0, ranges),
                                entry(2, out.as_entire_binding()),
                                entry(3, phase2_buffer.as_entire_binding()),
                                entry(4, calls_buffer.as_entire_binding()),
                            ],
                        ),
                        Source::Shadow(_) => unreachable!(),
                        Source::Quads | Source::Sorted(_) => {
                            let page = match source {
                                Source::Sorted(p) => p as usize,
                                _ => 2,
                            };
                            (
                                &flatten,
                                vec![
                                    entry(0, ranges),
                                    entry(1, sorted_buffers[page].as_entire_binding()),
                                    entry(2, out.as_entire_binding()),
                                ],
                            )
                        }
                    };
                    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: None,
                        layout: &pipeline.get_bind_group_layout(0),
                        entries: &entries,
                    });
                    pass.set_pipeline(pipeline);
                    pass.set_bind_group(0, &group, &[]);
                    pass.dispatch_workgroups(count as u32, 1, 1);
                }
            }
            queue.submit([encoder.finish()]);
            let got = read_back(&out, plan.total);
            // Phase 1's and the translucent calls: each of their draws, in order.
            let expected: Vec<u32> = (0..draws.len())
                .filter(|i| !(phase1..solid).contains(i))
                .flat_map(|i| indices(&draws[i], pages[i].1))
                .collect();
            let drawn: Vec<u32> = buffers
                .calls
                .iter()
                .enumerate()
                .filter(|(c, _)| !(plan.phase1_calls..plan.solid_calls).contains(c))
                .flat_map(|(_, c)| got[c.first as usize..(c.first + c.count) as usize].to_vec())
                .collect();
            assert_eq!(drawn, expected);
            // Phase 2: page 1's run drew nothing; page 0's holds the fourth
            // draw's indices.
            if phase1 < solid {
                let counts = read_back(&calls_buffer, phase2_calls.len() as u64 * 5);
                assert_eq!(counts[0], 0);
                assert_eq!(counts[5], draws[3][0]);
                let run = &buffers.calls[plan.phase1_calls + 1];
                assert_eq!(
                    got[run.first as usize..(run.first + draws[3][0]) as usize],
                    indices(&draws[3], None)
                );
            }
        }
    }

    #[test]
    fn block_table_generations_are_nonzero_and_unique_across_threads() {
        let mut all: Vec<u64> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..4)
                .map(|_| {
                    scope.spawn(|| {
                        (0..256)
                            .map(|_| next_block_table_generation())
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            handles
                .into_iter()
                .flat_map(|h| h.join().unwrap())
                .collect()
        });
        assert!(all.iter().all(|&g| g > 0));
        all.sort_unstable();
        let before = all.len();
        all.dedup();
        assert_eq!(all.len(), before);
    }

    #[test]
    fn plan_reuses_by_source_scratch_without_reallocating() {
        let (draws, pages, solid) = sample();
        let mut buffers = PlanBuffers::default();

        // Warm up with phase 1, phase 2 (Seen), and two sorted pages.
        let first = buffers.plan(&draws, &pages, 2, solid, 4);
        let outer_cap = buffers.by_source.capacity();
        let outer_ptr = buffers.by_source.as_ptr();
        let inner_state: Vec<(usize, *const Range)> = buffers
            .by_source
            .iter()
            .map(|(_, list)| (list.capacity(), list.as_ptr()))
            .collect();

        // Steady-state repeat must not reallocate outer or inner scratch Vecs.
        let second = buffers.plan(&draws, &pages, 2, solid, 4);
        assert_eq!(second, first);
        assert_eq!(buffers.by_source.capacity(), outer_cap);
        assert_eq!(buffers.by_source.as_ptr(), outer_ptr);
        for ((_, list), &(cap, ptr)) in buffers.by_source.iter().zip(&inner_state) {
            assert_eq!(list.capacity(), cap);
            assert_eq!(list.as_ptr(), ptr);
        }
        // Multi-source plan with reused scratch matches a fresh scratch in calls, ranges, and segments.
        let mut multi = PlanBuffers::default();
        let multi_fresh = multi.plan(&draws, &pages, 2, solid, 4);
        assert_eq!(second, multi_fresh);
        assert_eq!(buffers.calls, multi.calls);
        assert_eq!(buffers.ranges, multi.ranges);
        assert_eq!(buffers.segments, multi.segments);

        // Frame with only solid Quads must skip empty cached buckets without emitting empty segments.
        let solid_only_plan = buffers.plan(&draws[..solid], &pages[..solid], solid, solid, 4);
        let mut fresh = PlanBuffers::default();
        let fresh_plan = fresh.plan(&draws[..solid], &pages[..solid], solid, solid, 4);
        assert_eq!(solid_only_plan, fresh_plan);
        assert_eq!(buffers.calls, fresh.calls);
        assert_eq!(buffers.ranges, fresh.ranges);
        assert_eq!(buffers.segments, fresh.segments);
        assert_eq!(buffers.by_source.capacity(), outer_cap);
        assert_eq!(buffers.by_source.as_ptr(), outer_ptr);
    }

    #[test]
    fn fill_block_ids_reuses_scratch_without_reallocating() {
        let mut scratch = Vec::new();
        fill_block_ids(&mut scratch, 42, GRAIN * 8);
        assert_eq!(scratch, [42u32; 8]);
        let cap = scratch.capacity();
        let ptr = scratch.as_ptr();

        for (id, blocks) in [(7u32, 1u64), (99, 5), (13, 8), (0, 3)] {
            fill_block_ids(&mut scratch, id, GRAIN * blocks);
            assert_eq!(scratch.len(), blocks as usize);
            assert!(scratch.iter().all(|&x| x == id));
            assert_eq!(scratch.capacity(), cap);
            assert_eq!(scratch.as_ptr(), ptr);
        }
    }

    /// A world that left gives its flat buffers back (#19332): `release` returns the
    /// origins, index list, ranges and phase 2 calls the world grew to the sizes `new`
    /// made, and the next world's frame grows them again.
    #[test]
    fn a_world_that_left_gives_its_flat_buffers_back() {
        use super::super::upload::Uploads;
        let _gpu = crate::gfx::test_gpu::lock();
        let Some(adapter) = crate::gfx::test_gpu::adapter() else {
            return;
        };
        // The peak frame stages `phase2_calls` with `INDIRECT`, which the device refuses
        // without indirect execution (production adds that usage only when the flag is set).
        if !adapter
            .get_downlevel_capabilities()
            .flags
            .contains(wgpu::DownlevelFlags::INDIRECT_EXECUTION)
        {
            crate::gfx::test_gpu::skip_or_fail("no indirect draws");
            return;
        }
        let Some((device, queue)) =
            crate::gfx::test_gpu::request_device(&adapter, &Default::default())
        else {
            return;
        };
        let terrain_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Flat test terrain layout"),
            entries: &[],
        });
        let Some(mut flat) = Flat::test_flat(&device, &terrain_layout, 4 * GRAIN, true) else {
            crate::gfx::test_gpu::skip_or_fail("flat pipelines unavailable");
            return;
        };
        let (origins_start, indices_start, ranges_start, calls_start) = (
            flat.origins.size(),
            flat.indices.size(),
            flat.ranges.size(),
            flat.phase2_calls.size(),
        );
        let phase2 = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("test phase 2 draws"),
            size: 8 * 20,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::INDIRECT
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sorted = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("test sorted indices"),
            size: 16,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        // Eight solid draws: four in phase 1, then four phase 2 draws on alternating pages
        // (four calls, so the phase 2 call table grows too).
        let draws: Vec<[u32; 5]> = (0..8u32).map(|i| [6, 1, 0, i * 6, 0]).collect();
        let pages = [
            (0u32, None),
            (0, None),
            (0, None),
            (0, None),
            (0, None),
            (1, None),
            (0, None),
            (1, None),
        ];
        let origins = [
            (0u32, [1.0f32; 4]),
            (1, [2.0; 4]),
            (2, [3.0; 4]),
            (3, [4.0; 4]),
        ];
        let mut uploads = Uploads::new(&device);
        let frame = |flat: &mut Flat, uploads: &mut Uploads, grow: bool| {
            let mut encoder = device.create_command_encoder(&Default::default());
            let prepared = flat.prepare(
                &device,
                &mut encoder,
                uploads,
                &draws,
                &pages,
                4,
                8,
                [0; MARKS],
                [0; 3],
                0..0,
                Some(&phase2),
                None,
                false,
                // A world with no sections' origins still holds the four it grew by; the
                // second world starts from the empty store and writes its own.
                origins[..if grow { 4 } else { 2 }].iter().copied(),
                |_| sorted.clone(),
                &sorted,
                false,
                None,
                None,
            );
            uploads.finish(&encoder);
            queue.submit([encoder.finish()]);
            prepared
        };
        assert!(
            frame(&mut flat, &mut uploads, true),
            "a peak view draws flat"
        );
        assert_eq!(flat.origin_capacity, 4);
        assert_eq!(flat.origins.size(), 4 * 16);
        assert_eq!(flat.index_capacity, 64);
        assert_eq!(flat.indices.size(), 64 * 4);
        assert!(flat.range_capacity > 1, "the ranges grew");
        assert_eq!(flat.ranges.size(), flat.range_capacity * 16);
        assert_eq!(flat.phase2_call_capacity, 4);
        assert_eq!(flat.phase2_calls.size(), 4 * 20);
        assert!(
            flat.phase2_group.is_some(),
            "the frame's flat groups are bound"
        );
        flat.release(&device);
        assert_eq!(
            (flat.origin_capacity, flat.origins.size()),
            (1, origins_start),
            "origins back to the start"
        );
        assert_eq!(
            (flat.index_capacity, flat.indices.size()),
            (4, indices_start),
            "the index list back to the start"
        );
        assert_eq!(
            (flat.range_capacity, flat.ranges.size()),
            (1, ranges_start),
            "the ranges back to the start"
        );
        assert_eq!(
            (flat.phase2_call_capacity, flat.phase2_calls.size()),
            (1, calls_start),
            "phase 2 calls back to the start"
        );
        assert!(
            flat.pages.is_empty()
                && flat.groups.is_empty()
                && flat.phase2_group.is_none()
                && flat.calls.is_empty(),
            "no world's pages, bind groups or calls stay"
        );
        // The next world's frame grows the buffers from the start again.
        assert!(frame(&mut flat, &mut uploads, false));
        assert_eq!(flat.origin_capacity, 2);
        assert_eq!(flat.origins.size(), 2 * 16);
        assert_eq!(flat.index_capacity, 64);
        assert!(flat.range_capacity > 1);
        assert_eq!(flat.phase2_call_capacity, 4);
        assert!(flat.phase2_group.is_some());
        // Direct draws let go of their index buffers when the arenas do, on a dimension change
        // (`clear`) too, and give their room back with the world.
        flat.direct = true;
        for leaves in [false, true] {
            assert!(frame(&mut flat, &mut uploads, false));
            assert!(flat.direct_quads.is_some() && !flat.direct_data.is_empty());
            flat.direct_sorted.push((0, sorted.clone()));
            if leaves {
                flat.release(&device);
                assert_eq!(
                    (flat.direct_data.capacity(), flat.direct_sorted.capacity()),
                    (0, 0)
                );
            } else {
                flat.clear();
            }
            assert!(flat.direct_quads.is_none() && flat.direct_sorted.is_empty());
        }
    }
}

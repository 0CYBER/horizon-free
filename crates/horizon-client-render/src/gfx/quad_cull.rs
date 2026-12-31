//! Per-quad culling of solid section draws, on top of `cull`'s sections.
//!
//! Terrain is bound by the vertex stage, and most quads of a section in sight never make a
//! fragment: at render distance 32 over a forest, 4 of 5 are behind nearer terrain, turned
//! away, or so far that they cover no pixel centre. A compute pass (quad_cull.wgsl) reads
//! each quad of the frame's draws as the vertex stage would and writes the indices of the
//! ones that can reach the screen, in the draw's order, into an index buffer of its own;
//! each draw is split into chunks of up to `CHUNK` quads, an indirect draw each, under the
//! same base vertex. On flat frames the draw uses instance zero and the usual flat vertex
//! shader reads its section's origin by vertex. Elsewhere the instance names the origin.
//!
//! It follows `cull`'s two phases, so nothing is ever left out of a frame that could show:
//! a bit per quad remembers whether the last test saw it. Before the world pass, phase 1's
//! draws keep the quads that were seen and face the camera now. After phase 1 and `cull`'s
//! section test, every quad of phase 1's draws and of the sections the test saw is tested
//! against this frame's Hi-Z pyramid, and phase 2 draws those in sight that phase 1 did not.
//! A camera cut or a broken wall only moves quads to phase 2 for a frame. The bits of a
//! range of the arena are cleared when it is handed out again, so that quads lying in one
//! place (a face and the overlay drawn over it) always go in the same phase, in order.
//!
//! Where the buffer has no room for a chunk's choice, the chunk is drawn whole.
//!
//! On a discrete NVIDIA GPU every frame with enough quads culls them. On an integrated one the
//! compute shares the chip with the vertex work it saves, and a discrete AMD one can cost more
//! than it saves (#32542), so frames with and without it are timed in turns there and the
//! faster way is taken (`tune`).

use super::{
    arena::Arena,
    flat::Flat,
    pack_timing::PassTiming,
    tune::{Key, QUADS, Tune},
    upload::Uploads,
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
    time::Instant,
};

/// Quads in a chunk at most: its draw's indices are within 16 bits.
const CHUNK: u32 = 256;
/// The words of the unculled quads' indices, at the start of the index buffer
/// (quad_cull.wgsl's `PATTERN_WORDS`): 6 u16 a quad.
const PATTERN_WORDS: u32 = CHUNK * 3;
/// The words for the chosen quads' indices to start with: 3 a quad, so 700,000 quads in
/// 8 MiB. A view that keeps more gets a bigger buffer (`grown`).
const INDEX_WORDS: u32 = 2 << 20;
/// The most they grow to: 128 MiB of buffer, what every device binds.
const MAX_INDEX_WORDS: u32 = (1 << 25) - PATTERN_WORDS;
/// Frames whose word count can be on its way back at once.
const READBACKS: usize = 3;
/// Word counts over which the index buffer's peak use is taken before it may shrink.
const WINDOW: u32 = 1800;
/// Frames that list fewer solid quads than this draw them without it: the passes cost more
/// than they save (on an RTX 4060 at 1080p, a village at render distance 16, 300,000 quads,
/// lost 0.06 ms a frame, and at 32, 800,000, gained 0.1 ms).
const MIN_QUADS: u64 = 500_000;
/// Once on, it stays on down to this: a camera that turns lists more and fewer quads around
/// one number, and going on and off with it would test every section each time.
const OFF_QUADS: u64 = 400_000;
/// Frames under `OFF_QUADS` before it goes off.
const SETTLE: u32 = 120;
/// Frames drawn without it before its hold on the arena's pages, and their bits, go.
const IDLE: u32 = 600;
const UNTESTED: u32 = 1 << 31;
/// Workgroups along one dimension of a dispatch.
const ROW: u32 = 65535;
/// The dynamic offsets' stride (`min_uniform_buffer_offset_alignment` at most).
const RUN_STRIDE: u64 = 256;
const DRAW_BYTES: u64 = 5 * 4;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Chunk {
    base: u32,
    count: u32,
    instance: u32,
    phase2: u32,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Frame {
    size: [f32; 2],
    capacity: u32,
    phase1: u32,
}

/// Chunks of one arena page that follow each other.
#[derive(Clone, Copy)]
struct Run {
    page: u32,
    first: u32,
    count: u32,
}

struct Page {
    arena: wgpu::Buffer,
    /// A bit per 12 bytes of the page: the last test saw the quad starting there.
    seen: wgpu::Buffer,
    vertices: wgpu::BindGroup,
    lists: Option<wgpu::BindGroup>,
}

/// The frame's buffers that every page's lists bind.
#[derive(PartialEq)]
struct Shared {
    section_draws: wgpu::Buffer,
    origins: wgpu::Buffer,
    globals: wgpu::Buffer,
}

/// The words to make room for after a frame that asked for `asked` of them with room for
/// `words`: more once seven eighths are used, before a turn of the camera fills the rest.
fn grown(words: u32, asked: u32) -> u32 {
    if asked <= words / 8 * 7 {
        return words;
    }
    (asked / 4)
        .saturating_mul(5)
        .checked_next_multiple_of(1 << 20)
        .map_or(MAX_INDEX_WORDS, |n| n.min(MAX_INDEX_WORDS))
        .max(words)
}

/// The words to keep room for after a whole window of frames asked for `peak` at most:
/// fewer only where half or less will do, so that a use that comes and goes does not make
/// the buffer again and again, and never so few that `grown` would add to them at once.
fn shrunk(words: u32, peak: u32) -> u32 {
    let fit = grown(0, peak).max(INDEX_WORDS);
    if fit <= words / 2 { fit } else { words }
}

/// The index buffer's use over the last frames.
#[derive(Default)]
struct Usage {
    peak: u32,
    counts: u32,
}

impl Usage {
    /// Takes the words a frame asked for, with room for `words`: the room to have.
    fn asked(&mut self, words: u32, asked: u32) -> u32 {
        self.peak = self.peak.max(asked);
        self.counts += 1;
        let mut words = grown(words, asked);
        if self.counts == WINDOW {
            words = shrunk(words, self.peak);
            *self = Self::default();
        }
        words
    }
}

/// A frame's word count on its way back from the GPU.
struct Readback {
    buffer: wgpu::Buffer,
    state: Arc<AtomicU8>,
}

/// `Readback::state`: free, copied to by a frame, waiting for the map, mapped.
const FREE: u8 = 0;
const COPIED: u8 = 1;
const MAPPING: u8 = 2;
const MAPPED: u8 = 3;

/// Which frames the passes are for.
#[derive(Default)]
pub(super) struct Gate {
    on: bool,
    below: u32,
    idle: u32,
}

impl Gate {
    pub(super) fn on(&self) -> bool {
        self.on
    }

    /// Takes the solid quads a frame listed: whether it is one to cull.
    pub(super) fn listed(&mut self, quads: u64) -> bool {
        if quads >= OFF_QUADS {
            self.below = 0;
            self.on |= quads >= MIN_QUADS;
        } else if self.on {
            self.below += 1;
            self.on = self.below < SETTLE;
        }
        self.on
    }

    /// Takes whether a frame was culled: true once when too many in a row were not.
    fn idle(&mut self, culled: bool) -> bool {
        self.idle = if culled {
            0
        } else {
            self.idle.saturating_add(1)
        };
        self.idle == IDLE
    }
}

/// The frame's draws and what they are read with.
pub(super) struct Lists<'a> {
    /// The vertex shader looks up the origin by vertex instead of by instance.
    pub flat: bool,
    /// `cull`'s phase 2 draws.
    pub section_draws: &'a wgpu::Buffer,
    pub origins: &'a wgpu::Buffer,
    pub globals: &'a wgpu::Buffer,
    /// The world depth's size.
    pub size: [u32; 2],
    pub hiz: &'a wgpu::BindGroup,
}

/// Splits `draws` (the frame's solid draws, `phase1` of them phase 1's) into chunks in
/// `list`, and into runs of one page and phase in `runs`; the runs and chunks of phase 1.
/// Draws of an instance past `sections` are far tiles', drawn whole.
fn split_into(
    list: &mut Vec<Chunk>,
    runs: &mut Vec<Run>,
    draws: &[[u32; 5]],
    pages: &[(u32, Option<u32>)],
    phase1: usize,
    sections: usize,
) -> (usize, u32) {
    list.clear();
    runs.clear();
    let (mut first_runs, mut first_chunks) = (0, 0);
    for (i, (&[count, _, _, base, instance], &(page, _))) in draws.iter().zip(pages).enumerate() {
        if i == phase1 {
            (first_runs, first_chunks) = (runs.len(), list.len() as u32);
        }
        let quads = count / 6;
        let phase2 = i.checked_sub(phase1).map_or(0, |n| n as u32 + 1);
        let untested = if instance as usize >= sections {
            UNTESTED
        } else {
            0
        };
        for first in (0..quads).step_by(CHUNK as usize) {
            let at = list.len() as u32;
            // A run stops at the phases' border and a dispatch's width.
            match runs.get_mut(first_runs..).and_then(<[Run]>::last_mut) {
                Some(r) if r.page == page && r.count < ROW => r.count += 1,
                _ => runs.push(Run {
                    page,
                    first: at,
                    count: 1,
                }),
            }
            list.push(Chunk {
                base: base + first * 4,
                count: (quads - first).min(CHUNK) | untested,
                instance,
                phase2,
            });
        }
    }
    if phase1 >= draws.len() {
        (first_runs, first_chunks) = (runs.len(), list.len() as u32);
    }
    (first_runs, first_chunks)
}

#[cfg(test)]
fn split(
    draws: &[[u32; 5]],
    pages: &[(u32, Option<u32>)],
    phase1: usize,
    sections: usize,
) -> (Vec<Chunk>, Vec<Run>, usize, u32) {
    let (mut list, mut runs) = (Vec::new(), Vec::new());
    let (first_runs, first_chunks) =
        split_into(&mut list, &mut runs, draws, pages, phase1, sections);
    (list, runs, first_runs, first_chunks)
}

/// How a device that can cull quads does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Mode {
    /// In every frame the gate lets through.
    Always,
    /// In those frames where timing them both ways found it faster (`tune`).
    Measured,
}

#[derive(Clone, Copy)]
pub(super) struct Policy {
    pub mode: Mode,
    pub flat: bool,
}

/// Only the layout of an eligible measurement matters. A frame drawing a shader
/// pack or using another path in between leaves the measured layout alone.
fn select_layout(tune: &mut Tune, last_flat: &mut bool, flat: bool) {
    if *last_flat != flat {
        *last_flat = flat;
        // A fresh trial gets its own serial, so late results from the old one are dropped.
        *tune = Tune::new(&QUADS);
    }
}

pub struct QuadCull {
    pub(super) gate: Gate,
    pub(super) flat: bool,
    /// `Mode::Measured`'s choice.
    tune: Option<Tune>,
    tuned_flat: bool,
    /// Whether the tuner has this frame cull, and the mark its GPU time comes back with.
    on: bool,
    mark: Option<u32>,
    first: wgpu::ComputePipeline,
    second: wgpu::ComputePipeline,
    globals_layout: wgpu::BindGroupLayout,
    vertices_layout: wgpu::BindGroupLayout,
    lists_layout: wgpu::BindGroupLayout,
    indices: Option<wgpu::Buffer>,
    /// Words reserved for the chosen quads, after the pattern.
    wanted_words: u32,
    usage: Usage,
    readbacks: Vec<Readback>,
    cursor: wgpu::Buffer,
    frame: wgpu::Buffer,
    chunks: wgpu::Buffer,
    /// Phase 1's draws, then phase 2's.
    draws: wgpu::Buffer,
    runs: wgpu::Buffer,
    capacity: u64,
    run_capacity: u64,
    shared: Option<(Shared, wgpu::BindGroup)>,
    pages: Vec<Option<Page>>,
    /// The frame's chunks and runs, phase 1's then phase 2's.
    list: Vec<Chunk>,
    run_list: Vec<Run>,
    first_runs: usize,
    first_chunks: u32,
}

fn buffer(
    device: &wgpu::Device,
    label: &str,
    size: u64,
    usage: wgpu::BufferUsages,
) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size,
        usage: usage | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

/// The indices: the pattern of the quads drawn whole, then `words` for the chosen ones.
fn index_buffer(device: &wgpu::Device, words: u32) -> wgpu::Buffer {
    buffer(
        device,
        "Quad culling indices",
        u64::from(PATTERN_WORDS + words) * 4,
        wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::INDEX,
    )
}

fn entry(binding: u32, ty: wgpu::BufferBindingType) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

/// Whether and how: `HORIZON_QUAD_CULL=1`, `0` or `measure` says. Else, under Vulkan, always
/// on discrete NVIDIA GPUs, where the vertex work it saves is far past the compute it costs,
/// and where it measures faster on AMD and integrated Intel GPUs. A Radeon RX 9060 XT at
/// render distance 32 lost 0.07 ms a frame to it at 1080p (#32542).
pub(super) fn wanted(info: &wgpu::AdapterInfo, device: &wgpu::Device) -> Option<Policy> {
    let limits = device.limits();
    if limits.max_storage_buffers_per_shader_stage < 8 || limits.max_bind_groups < 4 {
        return None;
    }
    // Flat Vulkan is opt-in until the affected Intel drivers have been measured (#29393).
    let flat = info.backend == wgpu::Backend::Vulkan;
    let (mode, flat) = match std::env::var("HORIZON_QUAD_CULL").as_deref() {
        Ok("0") => return None,
        Ok("1") => (Mode::Always, flat),
        Ok("measure") => (Mode::Measured, flat),
        _ => (default_mode(info)?, false),
    };
    Some(Policy { mode, flat })
}

fn default_mode(info: &wgpu::AdapterInfo) -> Option<Mode> {
    use wgpu::DeviceType::{DiscreteGpu, IntegratedGpu};
    if info.backend != wgpu::Backend::Vulkan {
        return None;
    }
    match (info.device_type, info.vendor) {
        (DiscreteGpu, 0x10de) => Some(Mode::Always),
        (DiscreteGpu | IntegratedGpu, 0x1002) | (IntegratedGpu, 0x8086) => Some(Mode::Measured),
        _ => None,
    }
}

impl QuadCull {
    /// `terrain` is terrain.wgsl as it is compiled, `hiz` the layout of the depth pyramid's
    /// read group. `None` where the device will not make the passes.
    pub(super) fn new(
        device: &wgpu::Device,
        terrain: &str,
        hiz: &wgpu::BindGroupLayout,
        policy: Policy,
    ) -> Option<Self> {
        let memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let cull = Self::build(device, terrain, hiz, policy);
        let validation = pollster::block_on(validation.pop());
        let memory = pollster::block_on(memory.pop());
        if let Some(e) = validation.or(memory) {
            log::warn!("Horizon renderer: per-quad culling unavailable ({e})");
            return None;
        }
        Some(cull)
    }

    fn build(
        device: &wgpu::Device,
        terrain: &str,
        hiz: &wgpu::BindGroupLayout,
        policy: Policy,
    ) -> Self {
        use wgpu::BufferBindingType::{Storage, Uniform};
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Quad culling"),
            source: wgpu::ShaderSource::Wgsl(
                format!("{terrain}\n{}", include_str!("quad_cull.wgsl")).into(),
            ),
        });
        let layout = |label, entries: &[wgpu::BindGroupLayoutEntry]| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some(label),
                entries,
            })
        };
        let read = Storage { read_only: true };
        let write = Storage { read_only: false };
        let globals_layout = layout("Quad culling globals", &[entry(0, Uniform)]);
        let vertices_layout = layout("Quad culling vertices", &[entry(19, read)]);
        let mut run = entry(8, Uniform);
        if let wgpu::BindingType::Buffer {
            has_dynamic_offset, ..
        } = &mut run.ty
        {
            *has_dynamic_offset = true;
        }
        let lists_layout = layout(
            "Quad culling lists",
            &[
                entry(0, read),
                entry(1, write),
                entry(3, write),
                entry(4, write),
                entry(5, read),
                entry(6, read),
                entry(7, Uniform),
                run,
                entry(9, write),
            ],
        );
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Quad culling"),
            bind_group_layouts: &[
                Some(&globals_layout),
                Some(&vertices_layout),
                Some(hiz),
                Some(&lists_layout),
            ],
            ..Default::default()
        });
        let pipeline = |entry_point| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry_point),
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some(entry_point),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let storage = wgpu::BufferUsages::STORAGE;
        Self {
            gate: Gate::default(),
            flat: policy.flat,
            tune: (policy.mode == Mode::Measured).then(|| Tune::new(&QUADS)),
            tuned_flat: false,
            on: false,
            mark: None,
            first: pipeline("cull_first"),
            second: pipeline("cull_second"),
            globals_layout,
            vertices_layout,
            lists_layout,
            // Made by the first frame that culls.
            indices: None,
            wanted_words: INDEX_WORDS,
            usage: Usage::default(),
            readbacks: Vec::new(),
            cursor: buffer(
                device,
                "Quad culling cursor",
                4,
                storage | wgpu::BufferUsages::COPY_SRC,
            ),
            frame: buffer(
                device,
                "Quad culling frame",
                16,
                wgpu::BufferUsages::UNIFORM,
            ),
            chunks: buffer(device, "Quad culling chunks", 16, storage),
            draws: buffer(device, "Quad culling draws", DRAW_BYTES, storage),
            runs: buffer(
                device,
                "Quad culling runs",
                RUN_STRIDE,
                wgpu::BufferUsages::UNIFORM,
            ),
            capacity: 0,
            run_capacity: 0,
            shared: None,
            pages: Vec::new(),
            list: Vec::new(),
            run_list: Vec::new(),
            first_runs: 0,
            first_chunks: 0,
        }
    }

    /// Before every frame: an abandoned one may have left its choice and mark.
    pub(super) fn begin_frame(&mut self) {
        self.on = false;
        self.mark = None;
    }

    /// Start over on a layout change where both layouts can be measured.
    pub(super) fn tune_layout(&mut self, flat: bool) {
        if self.flat
            && self.gate.on()
            && let Some(tune) = &mut self.tune
        {
            select_layout(tune, &mut self.tuned_flat, flat);
        }
    }

    /// The terrain it was measured on is gone: what comes next, a new world of the same size
    /// too, is measured for itself.
    pub(super) fn forget_choice(&mut self) {
        if let Some(tune) = &mut self.tune {
            *tune = Tune::new(&QUADS);
        }
    }

    /// Before a frame that could cull quads: whether it should, which also forces `cull`'s
    /// section test. Where measured, this is one frame of the tuner's.
    pub(super) fn wants(&mut self, key: Key, now: Instant) -> bool {
        if !self.gate.on() {
            return false;
        }
        let Some(tune) = &mut self.tune else {
            return true;
        };
        self.mark = tune.frame(key, now);
        self.on = tune.on();
        self.on
    }

    /// Whether the tuner lets this frame cull, after `wants`.
    pub(super) fn allowed(&self) -> bool {
        self.tune.is_none() || self.on
    }

    /// The GPU time of a marked frame, this one's or another tuner's.
    pub(super) fn sample(&mut self, mark: u32, ms: f32) {
        if let Some(tune) = &mut self.tune {
            tune.sample(mark, ms);
        }
    }

    fn clear_view(&mut self) {
        self.pages = Vec::new();
        self.shared = None;
        self.indices = None;
        self.wanted_words = INDEX_WORDS;
        self.usage = Usage::default();
    }

    /// A world left or culling idle: there may be no next prepare to replace the buffer.
    pub(super) fn release(&mut self) {
        self.clear_view();
        // Old counts, even those still mapping, must not grow the next view's buffer.
        self.readbacks.clear();
    }

    /// Makes every buffer and binding again with the next frame, and leaves the word counts
    /// on their way: for a frame that may or may not have been submitted (`upload_again`).
    /// One whose copy never ran reads an older count.
    pub(super) fn remake(&mut self) {
        self.clear_view();
        self.capacity = 0;
        self.run_capacity = 0;
    }

    /// For a dropped encoder, or a buffer the device would not make: nothing of what was
    /// recorded or made is taken as done, and the next frame makes it again.
    pub(super) fn reset(&mut self) {
        self.remake();
        // Counts copied by the dropped encoder never arrive: what they map is stale.
        for r in &self.readbacks {
            let _ = r
                .state
                .compare_exchange(COPIED, FREE, Ordering::AcqRel, Ordering::Acquire);
        }
    }

    /// Takes in the word counts that came back, and asks for those of submitted frames.
    fn read_counts(&mut self, device: &wgpu::Device) {
        self.readbacks.resize_with(READBACKS, || Readback {
            buffer: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Quad culling count"),
                size: 4,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            state: Default::default(),
        });
        for r in &self.readbacks {
            match r.state.load(Ordering::Acquire) {
                COPIED => {
                    r.state.store(MAPPING, Ordering::Release);
                    let state = r.state.clone();
                    r.buffer
                        .slice(..)
                        .map_async(wgpu::MapMode::Read, move |result| {
                            let next = if result.is_ok() { MAPPED } else { FREE };
                            state.store(next, Ordering::Release);
                        });
                }
                MAPPED => {
                    let asked = r
                        .buffer
                        .slice(..)
                        .get_mapped_range()
                        .ok()
                        .and_then(|m| m.first_chunk::<4>().copied())
                        .map_or(0, u32::from_le_bytes);
                    r.buffer.unmap();
                    r.state.store(FREE, Ordering::Release);
                    self.wanted_words = self.usage.asked(self.wanted_words, asked);
                }
                _ => {}
            }
        }
    }

    /// After each world frame: a while without culling lets go of the pages, so a page the
    /// arena retired is not kept alive by a binding. Returns the mark to time this frame with,
    /// if it is one of a trial and was drawn the way the trial asked.
    pub(super) fn end_frame(&mut self, culled: bool) -> Option<u32> {
        if self.gate.idle(culled) {
            self.release();
        }
        let on = std::mem::take(&mut self.on);
        self.mark.take().filter(|_| culled == on)
    }

    /// Plan solid draws before flattening so they need only one set of indices.
    pub(super) fn plan(
        &mut self,
        draws: &[[u32; 5]],
        pages: &[(u32, Option<u32>)],
        phase1: usize,
        sections: usize,
    ) -> bool {
        (self.first_runs, self.first_chunks) = split_into(
            &mut self.list,
            &mut self.run_list,
            draws,
            pages,
            phase1,
            sections,
        );
        !self.list.is_empty()
    }

    /// The indirect calls replacing the flat solid calls. Phase 2 revisits phase 1's runs.
    pub(super) fn draw_calls(&self, limit: u32) -> usize {
        self.run_list[..self.first_runs]
            .iter()
            .chain(&self.run_list)
            .map(|r| r.count.div_ceil(limit.max(1)) as usize)
            .sum()
    }

    /// The frame's buffers and phase 1's pass, recorded before the world pass.
    pub(super) fn prepare(
        &mut self,
        device: &wgpu::Device,
        uploads: &mut Uploads,
        encoder: &mut wgpu::CommandEncoder,
        arena: &mut Arena,
        lists: Lists<'_>,
        timing: Option<&mut PassTiming>,
    ) {
        let Lists {
            flat,
            section_draws,
            origins,
            globals,
            size,
            hiz,
        } = lists;
        self.forget(encoder, arena);
        let previous = self.wanted_words;
        self.read_counts(device);
        if self.wanted_words != previous {
            self.indices = None;
            for page in self.pages.iter_mut().flatten() {
                page.lists = None;
            }
        }
        let indices = self
            .indices
            .get_or_insert_with(|| index_buffer(device, self.wanted_words));
        let chunks = self.list.len() as u64;
        if chunks > self.capacity {
            self.capacity = chunks.next_power_of_two();
            self.chunks = buffer(
                device,
                "Quad culling chunks",
                self.capacity * 16,
                wgpu::BufferUsages::STORAGE,
            );
            self.draws = buffer(
                device,
                "Quad culling draws",
                2 * self.capacity * DRAW_BYTES,
                wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::INDIRECT
                    | if cfg!(test) {
                        wgpu::BufferUsages::COPY_SRC
                    } else {
                        wgpu::BufferUsages::empty()
                    },
            );
            self.shared = None;
        }
        let runs = self.run_list.len() as u64;
        if runs > self.run_capacity {
            self.run_capacity = runs.next_power_of_two();
            self.runs = buffer(
                device,
                "Quad culling runs",
                self.run_capacity * RUN_STRIDE,
                wgpu::BufferUsages::UNIFORM,
            );
            self.shared = None;
        }
        // The pattern: the same each frame, and small.
        let pattern: Vec<u16> = (0..CHUNK as u16)
            .flat_map(|q| [0, 1, 2, 2, 3, 0].map(|c| q * 4 + c))
            .collect();
        uploads.buffer(encoder, indices, 0, bytemuck::cast_slice(&pattern));
        uploads.buffer(encoder, &self.chunks, 0, bytemuck::cast_slice(&self.list));
        let mut words = vec![0u32; (runs * RUN_STRIDE / 4) as usize];
        for (i, r) in self.run_list.iter().enumerate() {
            let at = i * (RUN_STRIDE / 4) as usize;
            words[at] = r.first;
            words[at + 1] = u32::from(flat);
        }
        uploads.buffer(encoder, &self.runs, 0, bytemuck::cast_slice(&words));
        uploads.buffer(encoder, &self.cursor, 0, bytemuck::bytes_of(&0u32));
        let frame = Frame {
            size: size.map(|s| s as f32),
            capacity: self.wanted_words,
            phase1: self.first_chunks,
        };
        uploads.buffer(encoder, &self.frame, 0, bytemuck::bytes_of(&frame));
        self.bind(device, arena, section_draws, origins, globals);
        if self.first_runs > 0 {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("Quad culling"),
                timestamp_writes: timing.and_then(|t| t.compute_writes("Quad culling 1")),
            });
            pass.set_pipeline(&self.first);
            // Phase 1's pass reads no depth, but the layout has its group.
            self.dispatch(&mut pass, hiz, &self.run_list[..self.first_runs]);
        }
    }

    /// Clears the bits of arena ranges handed out since the last frame that culled.
    fn forget(&mut self, encoder: &mut wgpu::CommandEncoder, arena: &mut Arena) {
        for (i, page) in self.pages.iter_mut().enumerate() {
            if page
                .as_ref()
                .is_some_and(|p| !arena.has_page(i as u32) || p.arena != *arena.buffer(i as u32))
            {
                *page = None;
            }
        }
        match arena.take_fresh() {
            Some(fresh) => {
                for (page, start, len) in fresh {
                    let Some(Some(p)) = self.pages.get(page as usize) else {
                        continue;
                    };
                    // Vertices of 24 bytes, a bit per 12.
                    let from = start / 16 * 4;
                    let to = ((start + len).div_ceil(16) * 4).min(p.seen.size());
                    if from < to {
                        encoder.clear_buffer(&p.seen, from, Some(to - from));
                    }
                }
            }
            None => {
                for p in self.pages.iter().flatten() {
                    encoder.clear_buffer(&p.seen, 0, None);
                }
            }
        }
    }

    fn bind(
        &mut self,
        device: &wgpu::Device,
        arena: &Arena,
        section_draws: &wgpu::Buffer,
        origins: &wgpu::Buffer,
        globals: &wgpu::Buffer,
    ) {
        let shared = Shared {
            section_draws: section_draws.clone(),
            origins: origins.clone(),
            globals: globals.clone(),
        };
        if self.shared.as_ref().is_none_or(|(s, _)| *s != shared) {
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Quad culling globals"),
                layout: &self.globals_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: globals.as_entire_binding(),
                }],
            });
            self.shared = Some((shared, group));
            for page in self.pages.iter_mut().flatten() {
                page.lists = None;
            }
        }
        let indices = self.indices.as_ref().expect("prepared quad indices");
        for r in &self.run_list {
            let at = r.page as usize;
            if self.pages.len() <= at {
                self.pages.resize_with(at + 1, || None);
            }
            let page = self.pages[at].get_or_insert_with(|| {
                let vertices = arena.buffer(r.page);
                Page {
                    arena: vertices.clone(),
                    seen: buffer(
                        device,
                        "Quad culling seen",
                        vertices.size().div_ceil(96 * 4) * 4,
                        wgpu::BufferUsages::STORAGE,
                    ),
                    vertices: device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("Quad culling vertices"),
                        layout: &self.vertices_layout,
                        entries: &[wgpu::BindGroupEntry {
                            binding: 19,
                            resource: vertices.as_entire_binding(),
                        }],
                    }),
                    lists: None,
                }
            });
            if page.lists.is_some() {
                continue;
            }
            let entries = [
                (0, self.chunks.as_entire_binding()),
                (1, self.draws.as_entire_binding()),
                (3, indices.as_entire_binding()),
                (4, self.cursor.as_entire_binding()),
                (5, section_draws.as_entire_binding()),
                (6, origins.as_entire_binding()),
                (7, self.frame.as_entire_binding()),
                (
                    8,
                    wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &self.runs,
                        offset: 0,
                        size: std::num::NonZeroU64::new(16),
                    }),
                ),
                (9, page.seen.as_entire_binding()),
            ]
            .map(|(binding, resource)| wgpu::BindGroupEntry { binding, resource });
            page.lists = Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Quad culling lists"),
                layout: &self.lists_layout,
                entries: &entries,
            }));
        }
    }

    fn dispatch(&self, pass: &mut wgpu::ComputePass<'_>, hiz: &wgpu::BindGroup, runs: &[Run]) {
        let Some((_, globals)) = &self.shared else {
            return;
        };
        pass.set_bind_group(0, globals, &[]);
        pass.set_bind_group(2, hiz, &[]);
        for (i, r) in runs.iter().enumerate() {
            let Some(Some(page)) = self.pages.get(r.page as usize) else {
                continue;
            };
            let Some(lists) = &page.lists else {
                continue;
            };
            let offset = i as u64 * RUN_STRIDE;
            pass.set_bind_group(1, &page.vertices, &[]);
            pass.set_bind_group(3, lists, &[offset as u32]);
            pass.dispatch_workgroups(r.count, 1, 1);
        }
    }

    /// Phase 2's pass, after this frame's depth pyramid and section test.
    pub(super) fn test(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        hiz: &wgpu::BindGroup,
        timing: Option<&mut PassTiming>,
    ) {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("Quad culling"),
            timestamp_writes: timing.and_then(|t| t.compute_writes("Quad culling 2")),
        });
        pass.set_pipeline(&self.second);
        self.dispatch(&mut pass, hiz, &self.run_list);
        drop(pass);
        // The words both passes asked for, for `grown`: read some frames on.
        let free = |r: &&Readback| r.state.load(Ordering::Acquire) == FREE;
        if let Some(r) = self.readbacks.iter().find(free) {
            encoder.copy_buffer_to_buffer(&self.cursor, 0, &r.buffer, 0, 4);
            r.state.store(COPIED, Ordering::Release);
        }
    }

    /// Draws phase 1's chunks, or with `second` phase 2's, under the pipeline bound, with
    /// the origins in the page table or at vertex slot 1. `flat` gives each page's vertices.
    /// Leaves the pass with another index buffer.
    pub(super) fn draw(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        flat: &Flat,
        second: bool,
        limit: u32,
    ) {
        let indices = self.indices.as_ref().expect("prepared quad indices");
        pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint16);
        let (runs, base) = if second {
            (&self.run_list[..], u64::from(self.first_chunks))
        } else {
            (&self.run_list[..self.first_runs], 0)
        };
        for r in runs {
            let Some(group) = flat.page_group(r.page) else {
                continue;
            };
            pass.set_bind_group(1, group, &[]);
            let mut first = r.first;
            let end = r.first + r.count;
            while first < end {
                // 0: wgpu replays the draws one by one, however many.
                let count = match limit {
                    0 => end - first,
                    _ => (end - first).min(limit),
                };
                pass.multi_draw_indexed_indirect(
                    &self.draws,
                    (base + u64::from(first)) * DRAW_BYTES,
                    count,
                );
                first += count;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_indices_grow_before_they_are_full_and_stay_in_bounds() {
        let start = super::INDEX_WORDS;
        assert_eq!(super::grown(start, start / 2), start);
        let more = super::grown(start, start);
        assert!(more > start && more / 8 * 7 >= start);
        // Never shrunk, and no bigger than a binding can be.
        assert_eq!(super::grown(more, 1), more);
        assert_eq!(super::grown(more, u32::MAX), super::MAX_INDEX_WORDS);
    }

    #[test]
    fn the_indices_shrink_after_a_window_of_low_use_and_not_back_and_forth() {
        let start = super::INDEX_WORDS;
        let spike = 8 * start;
        let mut usage = super::Usage::default();
        let big = usage.asked(start, spike);
        // The window that saw the spike keeps its room.
        let mut words = big;
        for _ in 1..super::WINDOW {
            words = usage.asked(words, start / 2);
        }
        assert_eq!(words, big);
        // The next one, all low, gives it back.
        for _ in 0..super::WINDOW {
            words = usage.asked(words, start / 2);
        }
        assert_eq!(words, start);
        // Use a little over half of the room keeps it.
        let mut words = big;
        for _ in 0..super::WINDOW {
            words = usage.asked(words, big / 5 * 3);
        }
        assert_eq!(words, big);
        // What it shrinks to is not grown again by the same use.
        let less = super::shrunk(big, big / 4);
        assert!(less < big);
        assert_eq!(super::grown(less, big / 4), less);
    }

    #[test]
    fn the_gate_stays_on_through_a_count_that_crosses_its_start() {
        let mut gate = super::Gate::default();
        assert!(!gate.listed(super::MIN_QUADS - 1));
        assert!(gate.listed(super::MIN_QUADS));
        for _ in 0..1000 {
            assert!(gate.listed(super::MIN_QUADS - 1));
        }
        // A short dip well under it does not turn it off either.
        for _ in 0..super::SETTLE - 1 {
            assert!(gate.listed(0));
        }
        assert!(gate.listed(super::MIN_QUADS - 1));
        for _ in 0..super::SETTLE - 1 {
            assert!(gate.listed(0));
        }
        assert!(!gate.listed(0));
        assert!(!gate.listed(super::MIN_QUADS - 1));
    }

    #[test]
    fn quad_trials_and_delayed_times_stay_with_their_draw_layout() {
        use super::{Key, QUADS, Tune, select_layout};
        use std::time::{Duration, Instant};

        let key = Key {
            pixels: 2e6,
            sections: 4_000.0,
            msaa: false,
        };
        let mut tune = Tune::new(&QUADS);
        let mut clock = Instant::now();
        let mut last_flat = false;
        let mut late = Vec::new();
        // Five seconds at 100 fps leaves a trial in progress. Per-section draws
        // benefit from culling. Save their times to also simulate a late readback.
        for i in 0..500 {
            clock += Duration::from_millis(10);
            select_layout(&mut tune, &mut last_flat, false);
            if let Some(mark) = tune.frame(key, clock) {
                let ms = if tune.on() { 8.0 } else { 10.0 };
                if i % 3 == 0 {
                    tune.sample(mark, ms);
                } else {
                    late.push((mark, ms));
                }
            }
        }
        assert!(!late.is_empty());
        // With flat draws, culling costs more. A sparse set of new timestamps
        // must not be outvoted by old ones arriving during the flat trial.
        for i in 0..700 {
            clock += Duration::from_millis(10);
            select_layout(&mut tune, &mut last_flat, true);
            if let Some(mark) = tune.frame(key, clock) {
                for (old, ms) in late.drain(..) {
                    tune.sample(old, ms);
                }
                if i % 4 == 0 {
                    tune.sample(mark, if tune.on() { 12.0 } else { 10.0 });
                }
            }
        }
        assert!(late.is_empty());
        assert!(!tune.on());
        // A completed decision also belongs to one layout.
        for _ in 0..700 {
            clock += Duration::from_millis(10);
            select_layout(&mut tune, &mut last_flat, false);
            if let Some(mark) = tune.frame(key, clock) {
                tune.sample(mark, if tune.on() { 8.0 } else { 10.0 });
            }
        }
        assert!(tune.on());
        select_layout(&mut tune, &mut last_flat, true);
        tune.frame(key, clock);
        assert!(!tune.on());
    }

    #[test]
    fn only_vulkan_gpus_cull_and_integrated_ones_only_as_measured() {
        use super::{Mode, default_mode};
        use wgpu::{Backend, DeviceType};
        let mode = |backend, device_type, vendor| {
            let mut info = wgpu::AdapterInfo::new(device_type, backend);
            info.vendor = vendor;
            default_mode(&info)
        };
        let (vulkan, discrete, shared) = (
            Backend::Vulkan,
            DeviceType::DiscreteGpu,
            DeviceType::IntegratedGpu,
        );
        assert_eq!(mode(vulkan, discrete, 0x10de), Some(Mode::Always));
        assert_eq!(mode(vulkan, discrete, 0x1002), Some(Mode::Measured));
        assert_eq!(mode(vulkan, shared, 0x1002), Some(Mode::Measured));
        assert_eq!(mode(vulkan, shared, 0x8086), Some(Mode::Measured));
        assert_eq!(mode(vulkan, shared, 0x10de), None);
        assert_eq!(mode(Backend::Gl, shared, 0x8086), None);
        assert_eq!(mode(Backend::Dx12, discrete, 0x10de), None);
        assert_eq!(mode(vulkan, DeviceType::Cpu, 0x10005), None);
    }

    #[test]
    fn draws_split_into_chunks_whose_runs_stop_at_pages_and_phases() {
        // Three draws of 600, 10 and 300 quads; the last one is phase 2's.
        let draws = [
            [3600, 1, 0, 100, 0],
            [60, 1, 0, 9000, 1],
            [1800, 0, 0, 20000, 2],
        ];
        let pages = [(0, None); 3];
        let (chunks, runs, first_runs, first_chunks) = super::split(&draws, &pages, 2, 3);
        assert_eq!(
            chunks
                .iter()
                .map(|c| (c.base, c.count, c.instance, c.phase2))
                .collect::<Vec<_>>(),
            [
                (100, 256, 0, 0),
                (1124, 256, 0, 0),
                (2148, 88, 0, 0),
                (9000, 10, 1, 0),
                (20000, 256, 2, 1),
                (21024, 44, 2, 1),
            ]
        );
        assert_eq!(
            runs.iter().map(|r| (r.first, r.count)).collect::<Vec<_>>(),
            [(0, 4), (4, 2)]
        );
        assert_eq!((first_runs, first_chunks), (1, 4));
    }

    /// Two sections with a different origin from section zero. Both are fading, so they
    /// should be drawn whole in their own phase. The shader must still look up the original
    /// section even when it writes a zero first instance for the flat pipeline.
    #[test]
    fn flat_quad_draws_use_instance_zero_in_both_phases() {
        use super::{Arena, Lists, Mode, Policy, QuadCull, Uploads};
        use crate::gfx::{Globals, cull, test_gpu};
        use wgpu::BufferUsages as Usage;
        let _gpu = test_gpu::lock();
        let Some((adapter, device, queue)) = test_gpu::optional_device() else {
            return;
        };
        if !test_gpu::require_support(
            cull::compute_hiz_supported(&adapter, &device)
                && device.limits().max_storage_buffers_per_shader_stage >= 8,
            "quad culling needs compute Hi-Z and eight storage bindings",
        ) {
            return;
        }
        let cull = cull::Cull::new(
            &device,
            wgpu::TextureFormat::Rgba8Unorm,
            cull::DepthTest::Compute,
        )
        .unwrap();
        let mut quads = QuadCull::new(
            &device,
            &crate::gfx::terrain_shader(),
            cull.hiz_read_layout().unwrap(),
            Policy {
                mode: Mode::Always,
                flat: true,
            },
        )
        .unwrap();
        let hiz = cull.hiz_read_group().unwrap();
        let mut arena = Arena::new(&device, 24, 64, true);
        let mut uploads = Uploads::new(&device);
        let mut encoder = device.create_command_encoder(&Default::default());
        let (page, _) = arena.alloc(&device, &mut encoder, 64).unwrap();
        let globals = super::buffer(
            &device,
            "globals",
            size_of::<Globals>() as u64,
            Usage::UNIFORM,
        );
        let origins = super::buffer(&device, "origins", 3 * 16, Usage::STORAGE);
        queue.write_buffer(&origins, 0, bytemuck::cast_slice(&[0.0f32, 0.0, 0.0, 1.0]));
        let draws = [[6, 1, 0, 4, 1], [12, 0, 0, 12, 2]];
        let phase2 = super::buffer(&device, "seen section", 20, Usage::STORAGE);
        queue.write_buffer(&phase2, 0, bytemuck::cast_slice(&[12u32, 1, 0, 12, 2]));
        for flat in [false, true] {
            let draw_instances = if flat { [0, 0] } else { [1, 2] };
            assert!(quads.plan(&draws, &[(page, None); 2], 1, 3));
            quads.prepare(
                &device,
                &mut uploads,
                &mut encoder,
                &mut arena,
                Lists {
                    flat,
                    section_draws: &phase2,
                    origins: &origins,
                    globals: &globals,
                    size: [32, 32],
                    hiz,
                },
                None,
            );
            quads.test(&mut encoder, hiz, None);
            uploads.finish(&encoder);
            queue.submit([encoder.finish()]);
            encoder = device.create_command_encoder(&Default::default());
            let (tx, rx) = std::sync::mpsc::channel();
            wgpu::util::DownloadBuffer::read_buffer(
                &device,
                &queue,
                &quads.draws.slice(..60),
                move |r| {
                    let bytes = r.unwrap();
                    tx.send(bytemuck::pod_read_unaligned::<[[u32; 5]; 3]>(&bytes))
                        .unwrap();
                },
            );
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            let [first, second] = draw_instances;
            assert_eq!(
                rx.recv().unwrap(),
                [
                    [6, 1, 0, 4, first],
                    [0, 1, 0, 4, first],
                    [12, 1, 0, 12, second]
                ]
            );
        }
    }

    #[test]
    fn the_shader_validates_after_the_terrain_shader() {
        let source = format!(
            "{}\n{}",
            crate::gfx::terrain_shader(),
            include_str!("quad_cull.wgsl")
        );
        let module = naga::front::wgsl::parse_str(&source)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&source)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap_or_else(|e| panic!("{e:?}"));
    }
}

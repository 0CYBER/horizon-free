//! The blocks around the camera a `blocks = true` pack's passes read (docs/api/shaders.md, the
//! prelude's `block_at`): a `BLOCK_GRID`³ `r32uint` texture, one texel a block, holding the pack's
//! `[[materials]]` id of the block's model and its fluid (`word`).
//!
//! The grid moves in 16-block steps, the camera near its middle. It is rebuilt on a worker thread
//! when the camera moves on to another step and, at most every `BLOCK_REBUILDS`, when the world's
//! blocks change; the render thread only gathers the sections in reach (one shared handle each)
//! and uploads the 16-block slices of the texture whose sections changed. Its corner, relative to
//! the player's camera, is written every frame.

use crate::chunk::Section;
use crate::chunk_map::ChunkMap;
use glam::{DVec3, IVec3};
use horizon_items::blocks::Fluid;
use horizon_shader_api::stages::{
    BLOCK_FILLED, BLOCK_FLUID_SHIFT, BLOCK_GRID, BLOCK_LEVEL_SHIFT, BLOCK_MATERIAL_MASK,
};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

/// The grid moves in steps of this many blocks, a section's side.
const STEP: i32 = 16;
/// Sections along each side of the grid.
const SECTIONS: usize = BLOCK_GRID as usize / 16;
/// The least time between two rebuilds for changed blocks alone (the grid not moved).
const BLOCK_REBUILDS: Duration = Duration::from_millis(100);
/// The grid's texels.
const TEXELS: usize = (BLOCK_GRID * BLOCK_GRID * BLOCK_GRID) as usize;
/// Where the corner goes while the texture holds nothing of this world yet: every cell lies
/// outside, and the cell side (`w`) is 0, which `block_at` reads as air whatever the cell, so
/// texels left from an earlier world never show.
const NOWHERE: f32 = -1.0e9;

/// A block state's texel: its `[[materials]]` id `material` (0 for none), the fluid in it with its
/// amount, 1 to 8, and whether it is anything but air (`stages::BLOCK_FILLED`).
pub fn word((fluid, level): (Fluid, u8), air: bool, material: u32) -> u32 {
    let kind = match fluid {
        Fluid::None => 0,
        Fluid::Water => 1,
        Fluid::Lava => 2,
        Fluid::Modded => 3,
    };
    let level = if kind == 0 {
        0
    } else {
        u32::from(level.min(15))
    };
    let filled = if air { 0 } else { BLOCK_FILLED };
    (material.min(BLOCK_MATERIAL_MASK))
        | level << BLOCK_LEVEL_SHIFT
        | kind << BLOCK_FLUID_SHIFT
        | filled
}

/// The id `RayHit.material` reports for a model whose faces draw with `layers`, in order
/// (`ray_lights::material_of`): the first whose sprite has one in `materials`.
pub fn material(layers: impl IntoIterator<Item = u32>, materials: &[(u32, u32)]) -> u32 {
    super::ray_lights::material_of(layers, materials)
}

/// Each block state's `word`, by state id: what the game hands the grid (`set_words`).
pub type Words = Arc<[u32]>;

pub struct BlockGrid {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    /// The corner of the grid the texture holds, camera-relative, and the side of a cell.
    pub corner: wgpu::Buffer,
    /// Each block state's texel.
    words: Words,
    /// The world corner and blocks' revision of the last rebuild sent, and when.
    built: Option<([i32; 3], (u64, u64), Instant)>,
    /// The sections of the last rebuild sent, by slot: a slot whose handle differs next time
    /// is built again (an edit makes the world copy a section this holds).
    sent: Vec<Option<Arc<Section>>>,
    /// The corner of the texels the texture holds.
    shown: Option<[i32; 3]>,
    worker: Option<Worker>,
    running: bool,
    spare: Job,
    /// Counts the worlds and the tables: a rebuild for an earlier one is dropped.
    epoch: u64,
    logged: bool,
}

/// A rebuild: the world it is for, the grid's corner, the sections in reach by slot
/// (`slot`), which 16-deep slices of z to build, and the texels.
struct Job {
    epoch: u64,
    origin: [i32; 3],
    words: Words,
    sections: Vec<Option<Arc<Section>>>,
    slices: [bool; SECTIONS],
    texels: Vec<u32>,
}

impl Default for Job {
    fn default() -> Self {
        Self {
            epoch: 0,
            origin: [0; 3],
            words: Arc::from([]),
            sections: vec![None; SECTIONS * SECTIONS * SECTIONS],
            slices: [false; SECTIONS],
            texels: Vec::new(),
        }
    }
}

/// The slot of the section `(x, y, z)` sections from the grid's corner.
fn slot(x: usize, y: usize, z: usize) -> usize {
    x + SECTIONS * (y + SECTIONS * z)
}

struct Worker {
    jobs: Sender<Job>,
    done: Receiver<Job>,
}

impl Worker {
    fn spawn() -> std::io::Result<Self> {
        let (jobs, job_rx) = mpsc::channel::<Job>();
        let (done_tx, done) = mpsc::channel();
        std::thread::Builder::new()
            .name("block grid".into())
            .spawn(move || {
                let mut states = Box::new([0u32; 4096]);
                while let Ok(mut job) = job_rx.recv() {
                    build(&mut job, &mut states);
                    // The sections go here, not on the render thread.
                    job.sections.iter_mut().for_each(|s| *s = None);
                    if done_tx.send(job).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self { jobs, done })
    }
}

/// Builds `job`'s texels in the slices it names, x fastest, then y, then z.
fn build(job: &mut Job, states: &mut [u32; 4096]) {
    let side = BLOCK_GRID as usize;
    job.texels.resize(TEXELS, 0);
    let word = |id: u32| job.words.get(id as usize).copied().unwrap_or(0);
    for sz in (0..SECTIONS).filter(|&z| job.slices[z]) {
        for sy in 0..SECTIONS {
            for sx in 0..SECTIONS {
                let base = sx * 16 + side * (sy * 16 + side * sz * 16);
                let section = job.sections[slot(sx, sy, sz)].as_deref();
                let uniform = section.map_or(Some(0), |s| s.blocks.uniform());
                if let Some(id) = uniform {
                    let w = word(id);
                    for (y, z) in (0..16).flat_map(|y| (0..16).map(move |z| (y, z))) {
                        let row = base + side * (y + side * z);
                        job.texels[row..row + 16].fill(w);
                    }
                    continue;
                }
                section.expect("not uniform").unpack(states);
                for (i, &id) in states.iter().enumerate() {
                    let (x, z, y) = (i & 15, i >> 4 & 15, i >> 8);
                    job.texels[base + x + side * (y + side * z)] = word(id);
                }
            }
        }
    }
}

impl BlockGrid {
    pub fn new(device: &wgpu::Device) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Native shader pack blocks"),
            size: wgpu::Extent3d {
                width: BLOCK_GRID,
                height: BLOCK_GRID,
                depth_or_array_layers: BLOCK_GRID,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D3,
            format: wgpu::TextureFormat::R32Uint,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = texture.create_view(&Default::default());
        let corner = wgpu::util::DeviceExt::create_buffer_init(
            device,
            &wgpu::util::BufferInitDescriptor {
                label: Some("Native shader pack block grid"),
                contents: bytemuck::cast_slice(&[NOWHERE, NOWHERE, NOWHERE, 0.0]),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            },
        );
        Self {
            texture,
            view,
            corner,
            words: Arc::from([]),
            built: None,
            sent: vec![None; SECTIONS * SECTIONS * SECTIONS],
            shown: None,
            worker: None,
            running: false,
            spare: Job::default(),
            epoch: 0,
            logged: false,
        }
    }

    /// Each block state's texel: the grid is built again from them.
    pub fn set_words(&mut self, words: Words) {
        self.words = words;
        self.clear();
    }

    /// Every section is gone (a new world): the grid reads air until the new world's is built,
    /// and a rebuild still running for the old one is dropped.
    pub fn clear(&mut self) {
        self.epoch += 1;
        (self.built, self.shown) = (None, None);
        self.sent.iter_mut().for_each(|s| *s = None);
    }

    /// Places the grid around `camera`, rebuilding it from `chunks` when it moved on to another
    /// step or the blocks' `revision` changed (at most every `BLOCK_REBUILDS` for that); a frame
    /// uploads a rebuild once it is back, a frame or two later.
    pub fn update(
        &mut self,
        queue: &wgpu::Queue,
        camera: DVec3,
        chunks: &ChunkMap,
        revision: (u64, u64),
    ) {
        match self.worker.as_ref().map(|w| w.done.try_recv()) {
            Some(Ok(job)) => self.landed(queue, job),
            Some(Err(TryRecvError::Disconnected)) => {
                self.worker = None;
                if std::mem::take(&mut self.running) {
                    self.clear();
                }
            }
            Some(Err(TryRecvError::Empty)) | None => {}
        }
        let (origin, now) = (grid_origin(camera), Instant::now());
        if !self.running && due(self.built, origin, revision, now) {
            self.send(chunks, origin, revision, now);
        }
        let corner = match self.shown {
            Some(shown) => (IVec3::from(shown).as_dvec3() - camera)
                .as_vec3()
                .extend(1.0)
                .to_array(),
            None => [NOWHERE, NOWHERE, NOWHERE, 0.0],
        };
        queue.write_buffer(&self.corner, 0, bytemuck::cast_slice(&corner));
    }

    /// Gathers the sections in reach and hands the worker the slices whose sections changed.
    fn send(&mut self, chunks: &ChunkMap, origin: [i32; 3], revision: (u64, u64), now: Instant) {
        let mut job = std::mem::take(&mut self.spare);
        let moved = self.built.is_none_or(|(o, ..)| o != origin);
        gather(chunks, origin, &mut job.sections);
        job.slices = changed(&job.sections, &self.sent, moved);
        self.built = Some((origin, revision, now));
        if !job.slices.contains(&true) {
            self.spare = job;
            return;
        }
        self.sent.clone_from(&job.sections);
        (job.epoch, job.origin, job.words) = (self.epoch, origin, self.words.clone());
        if self.worker.is_none() {
            match Worker::spawn() {
                Ok(w) => self.worker = Some(w),
                Err(e) => {
                    if !std::mem::replace(&mut self.logged, true) {
                        log::warn!("Horizon: the block grid's worker doesn't start: {e}");
                    }
                }
            }
        }
        let sent = match &self.worker {
            Some(w) => w.jobs.send(job).map_err(|mpsc::SendError(job)| job),
            None => Err(job),
        };
        match sent {
            Ok(()) => self.running = true,
            // Asked again next frame.
            Err(job) => {
                self.worker = None;
                self.spare = job;
                self.clear();
            }
        }
    }

    fn landed(&mut self, queue: &wgpu::Queue, job: Job) {
        self.running = false;
        if job.epoch == self.epoch {
            self.upload(queue, &job);
            self.shown = Some(job.origin);
        }
        self.spare = job;
    }

    /// Writes the slices `job` built.
    fn upload(&self, queue: &wgpu::Queue, job: &Job) {
        let side = BLOCK_GRID as usize;
        let slice = side * side * 16;
        for z in (0..SECTIONS).filter(|&z| job.slices[z]) {
            let texels = &job.texels[z * slice..(z + 1) * slice];
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: 0,
                        y: 0,
                        z: z as u32 * 16,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                bytemuck::cast_slice(texels),
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(BLOCK_GRID * 4),
                    rows_per_image: Some(BLOCK_GRID),
                },
                wgpu::Extent3d {
                    width: BLOCK_GRID,
                    height: BLOCK_GRID,
                    depth_or_array_layers: 16,
                },
            );
        }
    }

    /// Waits for the worker's rebuild, if one runs, and uploads it.
    #[cfg(test)]
    pub(in crate::gfx) fn settle(&mut self, queue: &wgpu::Queue) {
        if let Some(job) = (self.worker.as_ref())
            .filter(|_| self.running)
            .and_then(|w| w.done.recv().ok())
        {
            self.landed(queue, job);
        }
    }
}

/// Whether to rebuild the grid last sent for `origin` and `revision` at `now`: at once for a new
/// corner, at most every `BLOCK_REBUILDS` for changed blocks alone.
fn due(
    built: Option<([i32; 3], (u64, u64), Instant)>,
    origin: [i32; 3],
    revision: (u64, u64),
    now: Instant,
) -> bool {
    match built {
        None => true,
        Some((o, _, _)) if o != origin => true,
        Some((_, r, at)) => r != revision && now.duration_since(at) >= BLOCK_REBUILDS,
    }
}

/// The grid's world corner for `camera`: on the 16-block steps, the camera near its middle.
fn grid_origin(camera: DVec3) -> [i32; 3] {
    let half = f64::from(BLOCK_GRID) / 2.0;
    ((camera - half) / f64::from(STEP))
        .floor()
        .as_ivec3()
        .to_array()
        .map(|v| v * STEP)
}

/// The 16-deep slices of z to build: every one where the grid `moved`, else those holding a
/// section whose handle differs from the one `sent` last.
fn changed(
    sections: &[Option<Arc<Section>>],
    sent: &[Option<Arc<Section>>],
    moved: bool,
) -> [bool; SECTIONS] {
    let mut slices = [moved; SECTIONS];
    for (i, (now, before)) in sections.iter().zip(sent).enumerate() {
        let same = match (now, before) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        slices[i / (SECTIONS * SECTIONS)] |= !same;
    }
    slices
}

/// The sections of the grid at `origin`, by `slot`: none where no chunk is loaded or its column
/// doesn't reach.
fn gather(chunks: &ChunkMap, origin: [i32; 3], sections: &mut Vec<Option<Arc<Section>>>) {
    sections.clear();
    sections.resize(SECTIONS * SECTIONS * SECTIONS, None);
    for sz in 0..SECTIONS {
        for sx in 0..SECTIONS {
            let (cx, cz) = ((origin[0] >> 4) + sx as i32, (origin[2] >> 4) + sz as i32);
            let Some(chunk) = chunks.get_chunk(cx, cz) else {
                continue;
            };
            for sy in 0..SECTIONS {
                let y = origin[1] + 16 * sy as i32;
                if let Some(s) = chunk.section_index(y) {
                    sections[slot(sx, sy, sz)] = Some(chunk.sections[s].clone());
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "block_grid_tests.rs"]
mod tests;

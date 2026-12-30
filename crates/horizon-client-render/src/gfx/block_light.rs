//! The colour of block light for Horizon's shader packs (`[[lights]]`, docs/api/shaders.md):
//! a grid of cells around the camera, each holding the colour of the light sources that
//! reach it, averaged by how near each is, which the material stage reads through the
//! prelude's `block_light_color`. Block light keeps its own brightness (the light engine's,
//! which walls stop): the grid only tints it, so it needs no occlusion of its own.
//!
//! The grid is rebuilt on a worker thread when the camera moves on to another 16-block step or
//! the light sources change, from the sources the section meshes list (`SectionMesh::lights`),
//! and uploaded once built; until then the last one stays, its corner, relative to the
//! camera, written every frame.

use crate::fast_hash::FxHashMap;
use glam::{DVec3, IVec3, Vec3};
use std::sync::mpsc::{self, TryRecvError};
use std::time::{Duration, Instant};

use super::SectionKey;
use super::ray_lights::{Worker, due, gather};

/// Cells along each side of the grid.
pub const SIZE: u32 = 64;
/// The side of a cell, in blocks: the grid spans 128 blocks.
pub const CELL: f32 = 2.0;
/// The grid moves in steps of this many blocks.
const STEP: i32 = 16;
/// The blocks the grid spans on each axis.
const SPAN: i32 = SIZE as i32 * CELL as i32;
/// The least time between two tries to start a worker that failed to start.
const RESPAWN: Duration = Duration::from_secs(1);
/// The most sources one rebuild splats, the nearest first (a lava lake lists thousands).
const MAX_SOURCES: usize = 2048;
/// `[[lights]]` colours go up to 4; the cells keep them over 4 in 8 bits.
const COLOR_RANGE: f32 = 4.0;

/// The light-giving blocks each section mesh lists (`SectionMesh::lights`), `(block, state)`,
/// by section.
pub type SectionLights = FxHashMap<SectionKey, SectionSources>;

/// One section's light-giving blocks in 4 bytes each, a quarter of `([i32; 3], u32)`: lava
/// makes them millions in the Nether (98 MB at render distance 32). Shared, so the ray light
/// sources' worker reads them without a copy.
#[derive(Clone, PartialEq)]
pub struct SectionSources {
    /// The section's lowest corner.
    origin: [i32; 3],
    /// `state << 12 | y << 8 | z << 4 | x`, in the mesh's order. States are far under 2^20.
    cells: std::sync::Arc<[u32]>,
}

impl SectionSources {
    pub fn iter(&self) -> impl Iterator<Item = ([i32; 3], u32)> + '_ {
        let [x, y, z] = self.origin;
        self.cells.iter().map(move |&cell| {
            let at = |shift: u32| (cell >> shift & 15) as i32;
            ([x + at(0), y + at(8), z + at(4)], cell >> 12)
        })
    }

    pub fn len(&self) -> usize {
        self.cells.len()
    }

    pub fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }
}

/// The blocks of one section, so of one `>> 4` on every axis.
impl From<&[([i32; 3], u32)]> for SectionSources {
    fn from(blocks: &[([i32; 3], u32)]) -> Self {
        let origin = blocks.first().map_or([0; 3], |(p, _)| p.map(|v| v & !15));
        let cells = blocks
            .iter()
            .map(|&([x, y, z], state)| {
                debug_assert!(state < 1 << 20 && [x, y, z].map(|v| v & !15) == origin);
                state << 12 | ((y & 15) << 8 | (z & 15) << 4 | (x & 15)) as u32
            })
            .collect();
        Self { origin, cells }
    }
}

impl From<Vec<([i32; 3], u32)>> for SectionSources {
    fn from(blocks: Vec<([i32; 3], u32)>) -> Self {
        blocks.as_slice().into()
    }
}

/// The light a block state gives off: its `[[lights]]` colour and its level, 1 to 15.
pub type LightTable = FxHashMap<u32, ([f32; 3], u8)>;

pub struct BlockLight {
    texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    /// `block_light_grid`: the grid's corner, camera-relative, and the side of a cell.
    pub grid: wgpu::Buffer,
    table: LightTable,
    /// The world corner and the sources' revision of the last rebuild sent, and when.
    built: Option<([i32; 3], u64, Instant)>,
    /// The corner of the cells the texture holds, which the uniform is written against.
    shown: Option<[i32; 3]>,
    /// The worker, started by the first rebuild, whether it runs one, and the buffers of the
    /// last one, for the next.
    worker: Option<Worker<Job>>,
    running: bool,
    spare: Job,
    /// When the worker last failed to start: the next try waits `RESPAWN`, and the render
    /// thread never builds, so the texture keeps what it holds meanwhile.
    failed: Option<Instant>,
    /// Counts the worlds: a rebuild for an earlier one is dropped when it comes back.
    epoch: u64,
    /// The world changed: the next frame empties the texture.
    blank: bool,
    /// Whether any stage reads `block_light_colors` or `block_light_grid` (`NativePack::new`).
    /// A pack that never reads them keeps the blank texture and grid untouched.
    used: bool,
}

impl BlockLight {
    pub fn new(device: &wgpu::Device, table: LightTable) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Native shader pack block light colours"),
            size: wgpu::Extent3d {
                width: SIZE,
                height: SIZE,
                depth_or_array_layers: SIZE,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D3,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let grid = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Native shader pack block light grid"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            view: texture.create_view(&Default::default()),
            texture,
            grid,
            table,
            built: None,
            shown: None,
            worker: None,
            running: false,
            spare: Job::default(),
            failed: None,
            epoch: 0,
            blank: false,
            used: true,
        }
    }

    /// Sets whether any stage reads the block light grid (`NativePack::new`): when none does,
    /// [`Self::update`] skips both the CPU rebuild and the uploads.
    pub fn set_used(&mut self, used: bool) {
        self.used = used;
    }

    /// Every section is gone (a new world, a new dimension): the texture is emptied next
    /// frame, and a rebuild still running for the old one is dropped.
    pub(in crate::gfx) fn clear(&mut self) {
        self.epoch += 1;
        (self.built, self.shown, self.blank) = (None, None, true);
    }

    /// Places the grid around `camera`. The cells are rebuilt, on a worker thread, when it
    /// moved on to another step, or when `revision` (of `sections`' sources) changed, at most
    /// every 100 ms for that; a later frame uploads them once they are built. Until then the
    /// texture and its corner stay those of the last rebuild (blank before the first).
    pub fn update(
        &mut self,
        queue: &wgpu::Queue,
        camera: DVec3,
        sections: &SectionLights,
        revision: u64,
    ) {
        if !self.used {
            return;
        }
        match self.worker.as_ref().map(|w| w.done.try_recv()) {
            Some(Ok(job)) => self.landed(queue, job),
            // The worker is gone, and its rebuild with it: asked again of the next one.
            Some(Err(TryRecvError::Disconnected)) => {
                self.worker = None;
                if std::mem::take(&mut self.running) {
                    self.built = None;
                }
            }
            Some(Err(TryRecvError::Empty)) | None => {}
        }
        if std::mem::take(&mut self.blank) {
            self.write(queue, &vec![0; (SIZE * SIZE * SIZE * 4) as usize]);
        }
        let (origin, now) = (grid_origin(camera), Instant::now());
        if !self.running && due(self.built, origin, revision, now) {
            self.send(origin, camera, sections, revision, now);
        }
        // Against the corner of the cells the texture holds, which only an upload moves; a
        // blank texture tints nothing wherever it lies.
        let shown = IVec3::from(self.shown.unwrap_or(origin));
        let corner = (shown.as_dvec3() - camera).as_vec3();
        queue.write_buffer(
            &self.grid,
            0,
            bytemuck::cast_slice(&[corner.x, corner.y, corner.z, CELL]),
        );
    }

    /// Gathers the sections' lists for the grid at `origin` and sends them to the worker,
    /// started (again) if there is none. A request that can't be sent stays due.
    fn send(
        &mut self,
        origin: [i32; 3],
        camera: DVec3,
        sections: &SectionLights,
        revision: u64,
        now: Instant,
    ) {
        let waits = self
            .failed
            .is_some_and(|at| now.duration_since(at) < RESPAWN);
        if self.worker.is_none() && !waits {
            let (table, mut builder) = (self.table.clone(), Builder::default());
            let worker = Worker::spawn("block light", move |job: &mut Job| {
                builder.build(&table, job);
                // A section's list replaced since is freed here, not on the render thread.
                job.blocks.clear();
            });
            match worker {
                Ok(w) => (self.worker, self.failed) = (Some(w), None),
                Err(e) => {
                    if self.failed.replace(now).is_none() {
                        log::warn!("Horizon: the block light grid's worker doesn't start: {e}");
                    }
                }
            }
        }
        let Some(worker) = &self.worker else {
            return;
        };
        let mut job = std::mem::take(&mut self.spare);
        (job.epoch, job.origin, job.camera) = (self.epoch, origin, camera);
        // The sections' keys count from vanilla's lowest block, as they always have here.
        gather(origin, SPAN, crate::chunk::MIN_Y, sections, &mut job.blocks);
        match worker.jobs.send(job) {
            // Stamped once sent: gathering or a worker's start doesn't count toward the wait.
            Ok(()) => {
                (self.running, self.built) = (true, Some((origin, revision, Instant::now())));
            }
            // The worker is gone: the request stays due, for the next one.
            Err(mpsc::SendError(mut job)) => {
                (self.worker, self.failed) = (None, None);
                job.blocks.clear();
                self.spare = job;
            }
        }
    }

    /// The worker's rebuild came back: uploaded, unless it is for an earlier world.
    fn landed(&mut self, queue: &wgpu::Queue, job: Job) {
        self.running = false;
        if job.epoch == self.epoch {
            self.write(queue, &job.cells);
            self.shown = Some(job.origin);
        }
        self.spare = job;
    }

    fn write(&self, queue: &wgpu::Queue, cells: &[u8]) {
        queue.write_texture(
            self.texture.as_image_copy(),
            cells,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(SIZE * 4),
                rows_per_image: Some(SIZE),
            },
            self.texture.size(),
        );
    }

    /// Waits for the worker's rebuild, if one runs, and uploads it.
    #[cfg(test)]
    fn settle(&mut self, queue: &wgpu::Queue) {
        if let Some(job) = (self.worker.as_ref())
            .filter(|_| self.running)
            .and_then(|w| w.done.recv().ok())
        {
            self.landed(queue, job);
        }
    }
}

/// The grid's world corner for `camera`: on the 16-block steps, the camera near its middle.
fn grid_origin(camera: DVec3) -> [i32; 3] {
    ((camera - f64::from(SPAN / 2)) / f64::from(STEP))
        .floor()
        .as_ivec3()
        .to_array()
        .map(|v| v * STEP)
}

/// A rebuild for the worker: the world it is for, the grid's corner, the camera, the
/// light-giving blocks of the sections in its reach (`gather`), and the cells to build into.
#[derive(Default)]
struct Job {
    epoch: u64,
    origin: [i32; 3],
    camera: DVec3,
    blocks: Vec<SectionSources>,
    cells: Vec<u8>,
}

/// What it takes to build the cells, kept between rebuilds.
#[derive(Default)]
struct Builder {
    /// Each source in reach: its centre from the grid's corner, its colour, level, and
    /// distance² to the camera.
    sources: Vec<(Vec3, [f32; 3], f32, f64)>,
    /// Each cell's weighted colours and their weight.
    sum: Vec<[f32; 4]>,
}

impl Builder {
    /// Rebuilds `job`'s cells for its grid and blocks: RGBA8, x fastest, then y, then z.
    fn build(&mut self, table: &LightTable, job: &mut Job) {
        let n = SIZE as usize;
        job.cells.clear();
        job.cells.resize(n * n * n * 4, 0);
        if table.is_empty() {
            return;
        }
        let Self { sources, sum } = self;
        let corner = IVec3::from(job.origin).as_dvec3();
        sources.clear();
        for (pos, state) in job.blocks.iter().flat_map(|lights| lights.iter()) {
            let Some(&(color, level)) = table.get(&state) else {
                continue;
            };
            let center = IVec3::from(pos).as_dvec3() + 0.5;
            sources.push((
                (center - corner).as_vec3(),
                color,
                f32::from(level),
                center.distance_squared(job.camera),
            ));
        }
        if sources.len() > MAX_SOURCES {
            sources.select_nth_unstable_by(MAX_SOURCES, |a, b| a.3.total_cmp(&b.3));
            sources.truncate(MAX_SOURCES);
        }
        sum.clear();
        sum.resize(n * n * n, [0.0f32; 4]);
        for &(at, color, reach, _) in sources.iter() {
            let first = ((at - reach) / CELL).floor().max(Vec3::ZERO).as_ivec3();
            let last = ((at + reach) / CELL)
                .ceil()
                .min(Vec3::splat(SIZE as f32 - 1.0))
                .as_ivec3();
            for z in first.z..=last.z {
                for y in first.y..=last.y {
                    for x in first.x..=last.x {
                        let cell = (Vec3::new(x as f32, y as f32, z as f32) + 0.5) * CELL;
                        let d = cell.distance(at);
                        if d >= reach {
                            continue;
                        }
                        // As block light falls off: strongest at the source, gone at its level.
                        let w = (1.0 - d / reach).powi(2);
                        let s = &mut sum[x as usize + n * (y as usize + n * z as usize)];
                        s[0] += color[0] * w;
                        s[1] += color[1] * w;
                        s[2] += color[2] * w;
                        s[3] += w;
                    }
                }
            }
        }
        // A lava sea lists far more than are kept: its room isn't held between rebuilds.
        sources.shrink_to(MAX_SOURCES * 16);
        for (cell, s) in job.cells.as_chunks_mut::<4>().0.iter_mut().zip(sum.iter()) {
            if s[3] <= 0.0 {
                continue;
            }
            let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
            for i in 0..3 {
                cell[i] = byte(s[i] / s[3] / COLOR_RANGE);
            }
            cell[3] = byte(s[3]);
        }
    }
}

/// The cells of the grid with its corner at `origin`, from a builder of their own.
#[cfg(test)]
fn build(table: &LightTable, origin: [i32; 3], camera: DVec3, sections: &SectionLights) -> Vec<u8> {
    let mut job = Job {
        origin,
        camera,
        ..Job::default()
    };
    gather(origin, SPAN, crate::chunk::MIN_Y, sections, &mut job.blocks);
    Builder::default().build(table, &mut job);
    job.cells
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_sources_keep_their_blocks_below_zero() {
        let blocks = vec![([-16, -64, -1], 1), ([-1, -49, -16], 30_000)];
        let packed = SectionSources::from(blocks.clone());
        assert_eq!(packed.iter().collect::<Vec<_>>(), blocks);
    }

    /// `blocks` as `(block, state)` sources keyed by their sections, as the meshes list them.
    fn lit_sections(blocks: &[([i32; 3], u32)]) -> SectionLights {
        let mut map: FxHashMap<SectionKey, Vec<_>> = FxHashMap::default();
        for &(p, state) in blocks {
            let key = (p[0] >> 4, (p[1] - crate::chunk::MIN_Y) >> 4, p[2] >> 4);
            map.entry(key).or_default().push((p, state));
        }
        map.into_iter().map(|(k, v)| (k, v.into())).collect()
    }

    /// Cells built into the buffers of an earlier rebuild are those of a fresh builder.
    #[test]
    fn a_kept_builder_leaves_nothing_of_the_rebuild_before() {
        let mut table = LightTable::default();
        table.insert(1, ([2.0, 1.0, 0.0], 14));
        let (mut builder, mut job) = (Builder::default(), Job::default());
        let camera = DVec3::new(0.5, 64.5, 0.5);
        for blocks in [
            vec![([2, 64, 0], 1), ([20, 70, -3], 1)],
            vec![([-9, 60, 4], 1)],
            vec![],
        ] {
            let sections = lit_sections(&blocks);
            let origin = grid_origin(camera);
            (job.origin, job.camera) = (origin, camera);
            gather(
                origin,
                SPAN,
                crate::chunk::MIN_Y,
                &sections,
                &mut job.blocks,
            );
            builder.build(&table, &mut job);
            assert_eq!(job.cells, build(&table, origin, camera, &sections));
            assert_eq!(job.cells.iter().any(|&b| b != 0), !blocks.is_empty());
        }
    }

    /// The render thread only sends the rebuild; the texture's corner stays that of the cells it
    /// holds until the next ones are uploaded; a new world drops the old one's rebuild.
    #[test]
    fn the_shown_corner_moves_only_with_the_worker_s_cells() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((_, device, queue)) = crate::gfx::test_gpu::optional_device() else {
            return;
        };
        let mut table = LightTable::default();
        table.insert(1, ([1.0; 3], 15));
        let sections = lit_sections(&[([2, 64, 0], 1)]);
        let mut light = BlockLight::new(&device, table);
        let camera = DVec3::new(0.5, 64.5, 0.5);
        light.update(&queue, camera, &sections, 1);
        assert!(light.running && light.shown.is_none());
        light.settle(&queue);
        assert_eq!(light.shown, Some(grid_origin(camera)));
        assert!(light.spare.cells.iter().any(|&b| b != 0));
        assert!(light.spare.blocks.is_empty());

        let stepped = camera + DVec3::X * 16.0;
        light.update(&queue, stepped, &sections, 1);
        assert!(light.running);
        assert_eq!(light.shown, Some(grid_origin(camera)));
        light.settle(&queue);
        assert_eq!(light.shown, Some(grid_origin(stepped)));

        light.update(&queue, camera, &sections, 1);
        light.clear();
        light.settle(&queue);
        assert_eq!(light.shown, None);
        light.update(&queue, camera, &SectionLights::default(), 2);
        assert!(light.running && !light.blank);
        light.settle(&queue);
        assert_eq!(light.shown, Some(grid_origin(camera)));
    }

    /// A worker gone with a rebuild under way: a new one is started and given the latest request.
    #[test]
    fn a_lost_worker_s_rebuild_is_built_on_a_new_one() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((_, device, queue)) = crate::gfx::test_gpu::optional_device() else {
            return;
        };
        let mut table = LightTable::default();
        table.insert(1, ([1.0; 3], 15));
        let sections = lit_sections(&[([2, 64, 0], 1)]);
        let mut light = BlockLight::new(&device, table);
        let camera = DVec3::new(0.5, 64.5, 0.5);
        let (jobs, _job_rx) = mpsc::channel();
        let (_, done) = mpsc::channel();
        light.worker = Some(Worker { jobs, done });
        (light.running, light.built) = (true, Some((grid_origin(camera), 1, Instant::now())));
        light.update(&queue, camera, &sections, 1);
        assert!(light.worker.is_some() && light.running && light.shown.is_none());
        light.settle(&queue);
        assert_eq!(light.shown, Some(grid_origin(camera)));
    }

    #[test]
    fn a_source_tints_the_cells_it_reaches_with_its_colour() {
        let mut table = LightTable::default();
        table.insert(7, ([2.0, 1.0, 0.0], 14));
        let mut sections = FxHashMap::default();
        // A torch at world (8, 64, 8): section y = (64 - MIN_Y) / 16.
        let sy = (64 - crate::chunk::MIN_Y) / 16;
        sections.insert((0, sy, 0), vec![([8, 64, 8], 7)].into());
        let camera = DVec3::new(8.0, 64.0, 8.0);
        let origin = [-64, 0, -64];
        let cells = build(&table, origin, camera, &sections);
        let n = SIZE as usize;
        let at = |p: [i32; 3]| {
            let c = p
                .iter()
                .zip(origin)
                .map(|(v, o)| ((v - o) as f32 / CELL) as usize)
                .collect::<Vec<_>>();
            let i = (c[0] + n * (c[1] + n * c[2])) * 4;
            [cells[i], cells[i + 1], cells[i + 2], cells[i + 3]]
        };
        let near = at([8, 64, 8]);
        // The colour over 4, whatever the weight: (2, 1, 0) / 4.
        assert_eq!(&near[..3], &[128, 64, 0]);
        assert!(near[3] > 150);
        assert_eq!(at([8, 64, 40]), [0; 4], "past its level, nothing");
        assert!(
            build(&LightTable::default(), origin, camera, &sections)
                .iter()
                .all(|&b| b == 0)
        );
    }
}

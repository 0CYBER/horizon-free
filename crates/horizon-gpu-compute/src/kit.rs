//! One program on the GPU.
use crate::{Error, Groups, Memory, Program, Step, gpu::Buffer, gpu::Gpu};
use ash::vk;
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering::Relaxed},
    },
    thread::JoinHandle,
    time::Duration,
};

/// A run may take this long; a real one takes milliseconds.
const PATIENCE: u64 = 5_000_000_000;
/// Between two buffers an idle kit gives back. The driver holds up the renderer while it frees memory: a
/// kit's hundred buffers in one go, beside another kit's, cost a frame 20 ms.
const RELEASE_PAUSE: Duration = Duration::from_millis(5);

/// What one run is given and gives back, in host memory.
pub struct Frame {
    inputs: HashMap<&'static str, Buffer>,
    outputs: HashMap<&'static str, Buffer>,
}
impl Frame {
    /// The words of an input or an output. Not to be touched between a run's start and its end.
    pub fn words(&self, name: &str) -> &[AtomicU32] {
        (self.inputs.get(name))
            .or_else(|| self.outputs.get(name))
            .map_or(&[], Buffer::words)
    }
}
struct Shader {
    name: &'static str,
    pipeline: vk::Pipeline,
}
/// The memory of a kit, which it only has while it is awake.
struct Awake {
    buffers: HashMap<&'static str, Buffer>,
    frames: Vec<Arc<Frame>>,
}

/// An idle kit's memory, given back a buffer at a time. Dropping this frees what is left at once.
struct Release {
    hurry: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}
impl Release {
    fn start(awake: Awake) -> Self {
        let hurry = Arc::new(AtomicBool::new(false));
        let asked = hurry.clone();
        // Without a thread the closure is dropped, and all of it freed here.
        let thread = std::thread::Builder::new()
            .name("gpu memory".into())
            .spawn(move || {
                // A frame someone still reads goes with its last user.
                let frames = awake.frames.into_iter().filter_map(Arc::into_inner);
                let hosts =
                    frames.flat_map(|f| f.inputs.into_values().chain(f.outputs.into_values()));
                for buffer in awake.buffers.into_values().chain(hosts) {
                    drop(buffer);
                    if !asked.load(Relaxed) {
                        std::thread::park_timeout(RELEASE_PAUSE);
                    }
                }
            })
            .ok();
        Self { hurry, thread }
    }
}
impl Drop for Release {
    fn drop(&mut self) {
        self.hurry.store(true, Relaxed);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            let _ = thread.join();
        }
    }
}

/// A program, ready to run.
pub struct Kit {
    gpu: Arc<Gpu>,
    program: Program,
    proof: crate::ProgramProof,
    proven: bool,
    /// Whether the driver's folder says how this program did.
    settled: bool,
    queue: usize,
    shaders: Vec<Shader>,
    set_layout: vk::DescriptorSetLayout,
    layout: vk::PipelineLayout,
    sets: vk::DescriptorPool,
    set: vk::DescriptorSet,
    pool: vk::CommandPool,
    /// Every step up to the counted copies; then those.
    commands: [vk::CommandBuffer; 2],
    fence: vk::Fence,
    /// A timestamp for each [`Step::Time`], and the last run's.
    clock: vk::QueryPool,
    clocks: Vec<u64>,
    active_clocks: usize,
    awake: Option<Awake>,
    release: Option<Release>,
}

impl Kit {
    /// Compiles the program, which can take seconds the first time. It has no memory yet: see
    /// [`Self::wake`].
    pub fn open(gpu: &Arc<Gpu>, program: Program) -> Result<Self, Error> {
        gpu.available()?;
        let most = gpu.limits.max_per_stage_descriptor_storage_buffers;
        if program.bind.len() as u32 > most {
            return Err(format!("a shader of this device sees {most} buffers at most").into());
        }
        let proof = gpu.proof(program.fingerprint());
        let proven = proof.start()?;
        // From here on `Drop` cleans up whatever was made; destroying null handles is allowed.
        let mut kit = Self {
            gpu: gpu.clone(),
            program,
            proof,
            proven,
            settled: proven,
            queue: gpu.queue(),
            shaders: Vec::new(),
            set_layout: vk::DescriptorSetLayout::null(),
            layout: vk::PipelineLayout::null(),
            sets: vk::DescriptorPool::null(),
            set: vk::DescriptorSet::null(),
            pool: vk::CommandPool::null(),
            commands: [vk::CommandBuffer::null(); 2],
            fence: vk::Fence::null(),
            clock: vk::QueryPool::null(),
            clocks: Vec::new(),
            active_clocks: 0,
            awake: None,
            release: None,
        };
        if let Err(why) = kit.make() {
            // The try stays counted: a driver that never takes the program isn't asked at every start.
            kit.settled = true;
            return Err(why);
        }
        gpu.save_pipelines();
        Ok(kit)
    }
    fn make(&mut self) -> Result<(), Error> {
        let device = &self.gpu.device;
        let count = self.program.bind.len() as u32;
        // SAFETY: plain Vulkan calls on live handles and arguments. The shaders are this repository's, and
        // only ask for what `Gpu::able` checked.
        unsafe {
            self.fence = device.create_fence(&vk::FenceCreateInfo::default(), None)?;
            let times = self.program.steps.iter();
            let times = times.filter(|s| matches!(s, Step::Time)).count();
            self.clocks = vec![0; times];
            // Without timestamps there is no pool, and `Step::Time` does nothing.
            if times > 0 && self.gpu.clock_mask != 0 {
                let info = vk::QueryPoolCreateInfo::default()
                    .query_type(vk::QueryType::TIMESTAMP)
                    .query_count(times as u32);
                self.clock = device.create_query_pool(&info, None)?;
            }
            self.pool = device.create_command_pool(
                &vk::CommandPoolCreateInfo::default()
                    .queue_family_index(self.gpu.family)
                    .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
                None,
            )?;
            let commands = device.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(self.pool)
                    .command_buffer_count(2),
            )?;
            self.commands = [commands[0], commands[1]];
            let bindings: Vec<_> = (0..count)
                .map(|i| {
                    vk::DescriptorSetLayoutBinding::default()
                        .binding(i)
                        .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                        .descriptor_count(1)
                        .stage_flags(vk::ShaderStageFlags::COMPUTE)
                })
                .collect();
            self.set_layout = device.create_descriptor_set_layout(
                &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
                None,
            )?;
            let push = [vk::PushConstantRange::default()
                .stage_flags(vk::ShaderStageFlags::COMPUTE)
                .size(128)];
            self.layout = device.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default()
                    .set_layouts(&[self.set_layout])
                    .push_constant_ranges(&push),
                None,
            )?;
            let sizes = [vk::DescriptorPoolSize {
                ty: vk::DescriptorType::STORAGE_BUFFER,
                descriptor_count: count,
            }];
            self.sets = device.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(1)
                    .pool_sizes(&sizes),
                None,
            )?;
            self.set = device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(self.sets)
                    .set_layouts(&[self.set_layout]),
            )?[0];
            for (name, words) in &self.program.shaders {
                let info = vk::ShaderModuleCreateInfo::default().code(words);
                let module = device.create_shader_module(&info, None)?;
                let stage = vk::PipelineShaderStageCreateInfo::default()
                    .stage(vk::ShaderStageFlags::COMPUTE)
                    .module(module)
                    .name(c"main");
                let info = [vk::ComputePipelineCreateInfo::default()
                    .stage(stage)
                    .layout(self.layout)];
                let made = device.create_compute_pipelines(self.gpu.pipelines, &info, None);
                device.destroy_shader_module(module, None);
                self.shaders.push(Shader {
                    name,
                    pipeline: made.map_err(|(_, why)| why)?[0],
                });
            }
        }
        Ok(())
    }

    /// The same program again, with buffers and a queue of its own, to run beside this one. The two share the
    /// program's proof, and opening the second is no new try at it, so dropping it takes none back.
    pub fn twin(&self) -> Result<Self, Error> {
        let mut kit = Self {
            gpu: self.gpu.clone(),
            program: self.program.clone(),
            proof: self.proof.clone(),
            proven: self.proven,
            settled: true,
            queue: self.gpu.queue(),
            shaders: Vec::new(),
            set_layout: vk::DescriptorSetLayout::null(),
            layout: vk::PipelineLayout::null(),
            sets: vk::DescriptorPool::null(),
            set: vk::DescriptorSet::null(),
            pool: vk::CommandPool::null(),
            commands: [vk::CommandBuffer::null(); 2],
            fence: vk::Fence::null(),
            clock: vk::QueryPool::null(),
            clocks: Vec::new(),
            active_clocks: 0,
            awake: None,
            release: None,
        };
        kit.make()?;
        Ok(kit)
    }

    pub fn proof(&self) -> &crate::ProgramProof {
        &self.proof
    }

    pub fn gpu(&self) -> &Arc<Gpu> {
        &self.gpu
    }

    /// Whether this program has given the CPU's results on this device and driver before. Until it has,
    /// whoever uses it compares them, and says so with [`Self::prove`].
    pub fn proven(&self) -> bool {
        self.proven
    }
    pub fn prove(&mut self) {
        (self.proven, self.settled) = (true, true);
        self.proof.prove();
    }
    /// Says that a result was not the CPU's: the program can't be opened again. Who uses it stops the kits
    /// that are already open.
    pub fn refuse(&mut self) {
        self.settled = true;
        self.proof.refuse();
    }

    /// Takes the memory the program needs, unless it has it. The frames are the program's inputs and
    /// outputs.
    pub fn wake(&mut self) -> Result<Vec<Arc<Frame>>, Error> {
        self.gpu.available()?;
        if let Some(awake) = &self.awake {
            return Ok(awake.frames.clone());
        }
        // Never the old memory beside the new.
        self.release = None;
        let gpu = &self.gpu;
        let mut buffers = HashMap::new();
        for (name, memory) in &self.program.buffers {
            let size = match memory {
                Memory::Gpu(size) | Memory::Input(size) => *size,
                Memory::Table(bytes) => (bytes.len() as u64).next_multiple_of(4).max(16),
                Memory::Output(_) => continue,
            };
            buffers.insert(*name, gpu.buffer(size, false)?);
        }
        let mut frames = Vec::new();
        for _ in 0..self.program.frames {
            let mut frame = Frame {
                inputs: HashMap::new(),
                outputs: HashMap::new(),
            };
            for (name, memory) in &self.program.buffers {
                match memory {
                    Memory::Input(size) => frame.inputs.insert(name, gpu.buffer(*size, true)?),
                    Memory::Output(size) => frame.outputs.insert(name, gpu.buffer(*size, true)?),
                    _ => continue,
                };
            }
            frames.push(Arc::new(frame));
        }
        for (i, name) in self.program.bind.iter().enumerate() {
            let buffer = find(&buffers, name)?;
            let info = [vk::DescriptorBufferInfo {
                buffer: buffer.handle,
                offset: 0,
                range: vk::WHOLE_SIZE,
            }];
            let write = [vk::WriteDescriptorSet::default()
                .dst_set(self.set)
                .dst_binding(i as u32)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(&info)];
            // SAFETY: the set is in no command buffer that still runs, and the buffer is live.
            unsafe { gpu.device.update_descriptor_sets(&write, &[]) };
        }
        let filled = self.fill(&buffers);
        // As in `run`.
        self.settled |= filled.is_err();
        filled?;
        self.awake = Some(Awake {
            buffers,
            frames: frames.clone(),
        });
        Ok(frames)
    }
    /// Gives the memory back until the next [`Self::wake`], over about half a second; a frame's when its last
    /// user is done with it.
    pub fn sleep(&mut self) {
        if let Some(awake) = self.awake.take() {
            self.release = Some(Release::start(awake));
        }
    }
    /// Writes the tables.
    fn fill(&self, buffers: &HashMap<&'static str, Buffer>) -> Result<(), Error> {
        let tables: Vec<_> = (self.program.buffers.iter())
            .filter_map(|(name, memory)| match memory {
                Memory::Table(bytes) if !bytes.is_empty() => Some((*name, bytes)),
                _ => None,
            })
            .collect();
        let words = |bytes: &[u8]| bytes.len().div_ceil(4);
        let size = tables.iter().map(|(_, b)| words(b)).sum::<usize>().max(4);
        let staging = self.gpu.buffer(size as u64 * 4, true)?;
        let (device, at) = (&self.gpu.device, self.commands[0]);
        // SAFETY: the staging buffer holds every table one after the other, and is waited for.
        unsafe {
            device.begin_command_buffer(at, &vk::CommandBufferBeginInfo::default())?;
            let mut place = 0;
            for (name, bytes) in tables {
                for (to, from) in staging.words()[place..].iter().zip(bytes.chunks(4)) {
                    let mut word = [0; 4];
                    word[..from.len()].copy_from_slice(from);
                    to.store(u32::from_ne_bytes(word), Relaxed);
                }
                let region = vk::BufferCopy {
                    src_offset: place as u64 * 4,
                    dst_offset: 0,
                    size: words(bytes) as u64 * 4,
                };
                let to = find(buffers, name)?.handle;
                device.cmd_copy_buffer(at, staging.handle, to, &[region]);
                place += words(bytes);
            }
            self.gpu.barrier(at);
            device.end_command_buffer(at)?;
        }
        self.submit(at)
    }
    fn submit(&self, commands: vk::CommandBuffer) -> Result<(), Error> {
        let device = &self.gpu.device;
        // SAFETY: wait only for this submission. If completion is uncertain, abandon the
        // process-wide compute device before dropping any of its pending resources.
        unsafe {
            device.reset_fences(&[self.fence])?;
            self.gpu.submit(self.queue, commands, self.fence)?;
            let done = device.wait_for_fences(&[self.fence], true, PATIENCE);
            if done.is_err() {
                self.gpu.abandoned.store(true, Relaxed);
            }
            Ok(done?)
        }
    }

    fn record(&self, awake: &Awake, frame: &Frame, used: &[(&str, u64)]) -> Result<(), Error> {
        if !ours(&awake.frames, frame) {
            return Err("a frame of another kit, or from before this one slept".into());
        }
        let (gpu, at) = (&self.gpu, self.commands[0]);
        let buffer = |name: &str| {
            (awake.buffers.get(name))
                .or_else(|| frame.outputs.get(name))
                .ok_or_else(|| format!("no buffer {name}"))
        };
        let compute = vk::PipelineBindPoint::COMPUTE;
        // SAFETY: the handles live as long as the command buffer is used.
        unsafe {
            let device = &gpu.device;
            device.begin_command_buffer(at, &vk::CommandBufferBeginInfo::default())?;
            for (name, bytes) in used {
                let from = frame.inputs.get(name).ok_or("not an input")?;
                let to = buffer(name)?;
                if *bytes > from.size.min(to.size) {
                    return Err(format!("{name} is too long: {bytes} bytes").into());
                }
                if *bytes > 0 {
                    let region = vk::BufferCopy::default().size(*bytes);
                    device.cmd_copy_buffer(at, from.handle, to.handle, &[region]);
                }
            }
            let timed = self.clock != vk::QueryPool::null();
            if timed {
                device.cmd_reset_query_pool(at, self.clock, 0, self.clocks.len() as u32);
            }
            let mut time = 0;
            let sets = [self.set];
            device.cmd_bind_descriptor_sets(at, compute, self.layout, 0, &sets, &[]);
            for step in &self.program.steps {
                gpu.barrier(at);
                match step {
                    Step::Fill(name, value) => {
                        let to = buffer(name)?.handle;
                        device.cmd_fill_buffer(at, to, 0, vk::WHOLE_SIZE, *value);
                    }
                    Step::Copy(from, to) => {
                        let (from, to) = (buffer(from)?, buffer(to)?);
                        let region = vk::BufferCopy::default().size(from.size.min(to.size));
                        device.cmd_copy_buffer(at, from.handle, to.handle, &[region]);
                    }
                    Step::CopyCounted { .. } => {}
                    Step::Time if timed => {
                        let stage = vk::PipelineStageFlags::BOTTOM_OF_PIPE;
                        device.cmd_write_timestamp(at, stage, self.clock, time);
                        time += 1;
                    }
                    Step::Time => {}
                    Step::Run {
                        shader,
                        push,
                        groups,
                    } => {
                        let found = self.shaders.iter().find(|s| s.name == *shader);
                        let pipeline = found.ok_or("no such shader")?.pipeline;
                        device.cmd_bind_pipeline(at, compute, pipeline);
                        let mut bytes = [0u8; 128];
                        for (to, word) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(push) {
                            *to = word.to_ne_bytes();
                        }
                        let stage = vk::ShaderStageFlags::COMPUTE;
                        device.cmd_push_constants(at, self.layout, stage, 0, &bytes);
                        match *groups {
                            Groups::Direct([x, y, z]) => device.cmd_dispatch(at, x, y, z),
                            Groups::Indirect(name, word) => {
                                let from = buffer(name)?.handle;
                                device.cmd_dispatch_indirect(at, from, u64::from(word) * 4);
                            }
                        }
                    }
                }
            }
            gpu.barrier(at);
            device.end_command_buffer(at)?;
        }
        Ok(())
    }

    /// Every step once over the first `used` bytes of `frame`'s inputs. Its outputs then hold the results;
    /// the bytes of the counted ones come back in the steps' order.
    pub fn run(&mut self, frame: &Frame, used: &[(&str, u64)]) -> Result<Vec<u64>, Error> {
        self.gpu.available()?;
        let times = self
            .program
            .steps
            .iter()
            .filter(|s| matches!(s, Step::Time))
            .count();
        if times > self.clocks.len() {
            return Err("too many timestamps for the query pool".into());
        }
        self.active_clocks = 0;
        let mut done = self.steps(frame, used);
        if done.is_ok() && times != 0 && self.clock != vk::QueryPool::null() {
            // SAFETY: the run that wrote them was waited for.
            let read = unsafe {
                self.gpu.device.get_query_pool_results(
                    self.clock,
                    0,
                    &mut self.clocks[..times],
                    vk::QueryResultFlags::TYPE_64,
                )
            };
            match read {
                Ok(()) => self.active_clocks = times,
                Err(why) => done = Err(why.into()),
            }
        }
        // An error counts as a failed try.
        self.settled |= done.is_err();
        done
    }
    /// [`Self::run`] with other steps over the same shaders and buffers, for a smaller job. They may
    /// not have more [`Step::Time`]s than the program's own.
    pub fn run_steps(
        &mut self,
        steps: &mut Vec<Step>,
        frame: &Frame,
        used: &[(&str, u64)],
    ) -> Result<Vec<u64>, Error> {
        std::mem::swap(&mut self.program.steps, steps);
        let done = self.run(frame, used);
        std::mem::swap(&mut self.program.steps, steps);
        done
    }
    /// Milliseconds between each two of the last run's [`Step::Time`].
    pub fn times(&self) -> Vec<f64> {
        let stamps = &self.clocks[..self.active_clocks];
        millis(
            stamps,
            self.gpu.clock_mask,
            self.gpu.limits.timestamp_period,
        )
    }
    fn steps(&self, frame: &Frame, used: &[(&str, u64)]) -> Result<Vec<u64>, Error> {
        let awake = self.awake.as_ref().ok_or("asleep")?;
        self.record(awake, frame, used)?;
        self.submit(self.commands[0])?;
        let (mut sizes, mut copies) = (Vec::new(), Vec::new());
        for step in &self.program.steps {
            let Step::CopyCounted {
                from,
                to,
                counts,
                word,
                unit,
            } = step
            else {
                continue;
            };
            let from = find(&awake.buffers, from)?;
            let to = find(&frame.outputs, to)?;
            let count = (frame.words(counts).get(*word)).ok_or("a count's place")?;
            let bytes = u64::from(count.load(Relaxed)) * unit;
            let bytes = bytes.min(from.size).min(to.size);
            sizes.push(bytes);
            if bytes > 0 {
                copies.push((from.handle, to.handle, bytes));
            }
        }
        if !copies.is_empty() {
            let (gpu, at) = (&self.gpu, self.commands[1]);
            // SAFETY: the pool lets a command buffer be recorded again, and it isn't in use.
            unsafe {
                gpu.device
                    .begin_command_buffer(at, &vk::CommandBufferBeginInfo::default())?;
                for (from, to, bytes) in copies {
                    let region = vk::BufferCopy::default().size(bytes);
                    gpu.device.cmd_copy_buffer(at, from, to, &[region]);
                }
                gpu.barrier(at);
                gpu.device.end_command_buffer(at)?;
            }
            self.submit(at)?;
        }
        Ok(sizes)
    }
}
/// Whether `frame` is one of `frames`. Its address tells: no other frame can have it while the caller
/// still borrows this one.
fn ours(frames: &[Arc<Frame>], frame: &Frame) -> bool {
    frames
        .iter()
        .any(|own| std::ptr::eq(Arc::as_ptr(own), frame))
}
fn find<'a>(buffers: &'a HashMap<&'static str, Buffer>, name: &str) -> Result<&'a Buffer, Error> {
    (buffers.get(name)).ok_or_else(|| format!("no buffer {name}").into())
}
impl Drop for Kit {
    fn drop(&mut self) {
        if !self.settled {
            self.proof.forget();
        }
        let device = &self.gpu.device;
        if self.gpu.abandoned.load(Relaxed) {
            return;
        }
        // SAFETY: every run was waited for, so nothing is in use, and nothing is used after.
        unsafe {
            for shader in &self.shaders {
                device.destroy_pipeline(shader.pipeline, None);
            }
            device.destroy_pipeline_layout(self.layout, None);
            device.destroy_descriptor_set_layout(self.set_layout, None);
            device.destroy_descriptor_pool(self.sets, None);
            device.destroy_command_pool(self.pool, None);
            device.destroy_fence(self.fence, None);
            device.destroy_query_pool(self.clock, None);
        }
    }
}
/// The bits of a queue family's timestamps that count, from its `timestampValidBits`: 0 if it has none.
pub(crate) fn clock_mask(valid_bits: u32) -> u64 {
    u64::MAX.checked_shr(64 - valid_bits).unwrap_or(0)
}
/// Milliseconds between each two of `stamps`, of a clock that wraps at `mask` and ticks every `period` ns.
fn millis(stamps: &[u64], mask: u64, period: f32) -> Vec<f64> {
    let period = f64::from(period) / 1e6;
    (stamps.windows(2))
        .map(|w| (w[1].wrapping_sub(w[0]) & mask) as f64 * period)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_count_only_the_valid_bits_of_a_timestamp() {
        assert_eq!(clock_mask(0), 0);
        assert_eq!(clock_mask(64), u64::MAX);
        // A 36-bit clock that wraps between the two, with rubbish above its bits.
        let stamps = [0xabc0_000f_ffff_fff0, 0x1230_0000_0000_0010];
        assert_eq!(millis(&stamps, clock_mask(36), 1e6), [32.0]);
    }

    #[test]
    fn a_frame_is_only_its_own_kits_and_only_until_it_sleeps() {
        let frame = || {
            Arc::new(Frame {
                inputs: HashMap::new(),
                outputs: HashMap::new(),
            })
        };
        let (own, foreign) = (frame(), frame());
        let awake = [own.clone()];
        assert!(ours(&awake, &own));
        assert!(!ours(&awake, &foreign));
        // Woken again while the caller still holds the old frame.
        assert!(!ours(&[frame()], &own));
    }
}

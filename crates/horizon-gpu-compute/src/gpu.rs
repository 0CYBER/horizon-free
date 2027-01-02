//! The one Vulkan device of the process that computes.
use crate::Error;
use ash::vk;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::Relaxed},
    },
};

/// Less video memory than this is left to the renderer.
const MEMORY: u64 = 6 << 30;
/// Programs that run at once each want a queue.
const QUEUES: u32 = 8;
pub struct Gpu {
    _entry: ash::Entry,
    instance: ash::Instance,
    physical: vk::PhysicalDevice,
    pub(crate) device: ash::Device,
    pub(crate) family: u32,
    /// The bits a timestamp of `family` counts in: none if it writes no timestamps.
    pub(crate) clock_mask: u64,
    queues: Vec<Mutex<vk::Queue>>,
    next_queue: AtomicUsize,
    // After a fence fails, retain Vulkan allocations until process exit. The driver
    // may still be using any of the buffers bound to the failed submission.
    pub(crate) abandoned: AtomicBool,
    /// The driver's compiled shaders, on disk between runs.
    pub(crate) pipelines: vk::PipelineCache,
    saved: Mutex<usize>,
    folder: PathBuf,
    name: String,
    /// The device and its driver.
    identity: u64,
    pub(crate) limits: vk::PhysicalDeviceLimits,
}

pub(crate) struct Buffer {
    pub(crate) gpu: Arc<Gpu>,
    pub handle: vk::Buffer,
    memory: vk::DeviceMemory,
    pub size: u64,
    /// Host-visible buffers stay mapped.
    mapped: *mut u8,
}
// SAFETY: the memory is the buffer's own until it is dropped, and is only reached as atomics (`words`).
unsafe impl Send for Buffer {}
// SAFETY: as above.
unsafe impl Sync for Buffer {}
impl Drop for Buffer {
    fn drop(&mut self) {
        if self.gpu.abandoned.load(Relaxed) {
            return;
        }
        // SAFETY: a `Kit` waits for each of its runs, so nothing on the GPU uses the buffer.
        unsafe {
            self.gpu.device.destroy_buffer(self.handle, None);
            self.gpu.device.free_memory(self.memory, None);
        }
    }
}
impl Buffer {
    /// The mapped memory. Empty if it isn't.
    pub fn words(&self) -> &[AtomicU32] {
        if self.mapped.is_null() {
            return &[];
        }
        // SAFETY: mapped whole, aligned to at least 64 bytes, and `size` long.
        unsafe { std::slice::from_raw_parts(self.mapped.cast(), self.size as usize / 4) }
    }
}

struct Found {
    physical: vk::PhysicalDevice,
    family: u32,
    count: u32,
    clock_mask: u64,
    properties: vk::PhysicalDeviceProperties,
    identity: u64,
}

impl Gpu {
    /// The process's computing GPU, opened by the first call. `folder` is where the driver's compiled
    /// shaders are kept, and which programs have proven themselves: one for the whole game, as later calls
    /// get the first one's. An error says why there is none.
    pub fn get(folder: &Path) -> Result<Arc<Self>, Error> {
        // Never closed: drivers have crashed when the process ended while a device was being destroyed.
        static GPU: OnceLock<Result<Arc<Gpu>, String>> = OnceLock::new();
        let gpu = GPU
            .get_or_init(|| match Self::open(folder) {
                Ok(gpu) => Ok(Arc::new(gpu)),
                Err(why) => Err(why.to_string()),
            })
            .clone()
            .map_err(Error::from)?;
        gpu.available()?;
        Ok(gpu)
    }
    pub(crate) fn available(&self) -> Result<(), Error> {
        if self.abandoned.load(Relaxed) {
            return Err("a compute submission did not finish".into());
        }
        Ok(())
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    fn open(folder: &Path) -> Result<Self, Error> {
        // SAFETY: plain Vulkan calls on handles made here, with live arguments.
        unsafe {
            let entry = ash::Entry::load()?;
            let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_3);
            let instance = entry.create_instance(
                &vk::InstanceCreateInfo::default().application_info(&app),
                None,
            )?;
            let found = Self::on(entry.clone(), instance.clone(), folder);
            if found.is_err() {
                // `entry` is still here: the driver's library must not go before the instance.
                instance.destroy_instance(None);
            }
            found
        }
    }
    /// The device, if it can do what the shaders ask for: round to even and keep signed zeros in `f32`,
    /// `f64`, 64-bit integers, and add up across a subgroup.
    ///
    /// # Safety
    /// `instance` is live.
    unsafe fn able(instance: &ash::Instance, physical: vk::PhysicalDevice) -> Option<Found> {
        // SAFETY: as `open`.
        unsafe {
            let properties = instance.get_physical_device_properties(physical);
            if properties.device_type != vk::PhysicalDeviceType::DISCRETE_GPU
                || properties.api_version < vk::API_VERSION_1_3
            {
                return None;
            }
            let mut float = vk::PhysicalDeviceFloatControlsProperties::default();
            let mut subgroup = vk::PhysicalDeviceSubgroupProperties::default();
            let mut two = vk::PhysicalDeviceProperties2::default()
                .push_next(&mut float)
                .push_next(&mut subgroup);
            instance.get_physical_device_properties2(physical, &mut two);
            let mut eleven = vk::PhysicalDeviceVulkan11Features::default();
            let mut twelve = vk::PhysicalDeviceVulkan12Features::default();
            let mut features = vk::PhysicalDeviceFeatures2::default()
                .push_next(&mut eleven)
                .push_next(&mut twelve);
            instance.get_physical_device_features2(physical, &mut features);
            let base = features.features;
            let memory = instance.get_physical_device_memory_properties(physical);
            let local = (memory.memory_heaps_as_slice().iter())
                .filter(|h| h.flags.contains(vk::MemoryHeapFlags::DEVICE_LOCAL))
                .map(|h| h.size)
                .max()?;
            let on = |v: vk::Bool32| v == vk::TRUE;
            let able = on(float.shader_rounding_mode_rte_float32)
                && on(float.shader_signed_zero_inf_nan_preserve_float32)
                && subgroup
                    .supported_stages
                    .contains(vk::ShaderStageFlags::COMPUTE)
                && subgroup
                    .supported_operations
                    .contains(vk::SubgroupFeatureFlags::ARITHMETIC)
                && on(base.shader_float64)
                && on(base.shader_int64)
                && on(base.shader_int16)
                && on(eleven.storage_buffer16_bit_access)
                && on(twelve.scalar_block_layout)
                // The largest group of the shaders, and the most it shares.
                && properties.limits.max_compute_work_group_invocations >= 256
                && properties.limits.max_compute_work_group_size[0] >= 256
                && properties.limits.max_compute_shared_memory_size >= 32 << 10
                && local >= MEMORY;
            let identity = [
                properties.vendor_id,
                properties.device_id,
                properties.driver_version,
            ]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .chain(properties.pipeline_cache_uuid)
            .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
                (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
            });
            let families = instance.get_physical_device_queue_family_properties(physical);
            let (family, queue) = families.iter().enumerate().find(|(_, f)| {
                f.queue_flags.contains(vk::QueueFlags::COMPUTE)
                    && !f.queue_flags.contains(vk::QueueFlags::GRAPHICS)
            })?;
            able.then_some(Found {
                family: family as u32,
                count: queue.queue_count.min(QUEUES),
                clock_mask: crate::kit::clock_mask(queue.timestamp_valid_bits),
                physical,
                properties,
                identity,
            })
        }
    }
    /// # Safety
    /// `instance` was just made from `entry`.
    unsafe fn on(entry: ash::Entry, instance: ash::Instance, folder: &Path) -> Result<Self, Error> {
        // SAFETY: as `open`.
        unsafe {
            let Found {
                family,
                count,
                clock_mask,
                physical,
                properties,
                identity,
            } = (instance.enumerate_physical_devices()?.into_iter())
                .find_map(|d| Self::able(&instance, d))
                .ok_or("no suitable 6 GB graphics card with a dedicated compute queue")?;
            let priorities = vec![0.5; count as usize];
            let queues = [vk::DeviceQueueCreateInfo::default()
                .queue_family_index(family)
                .queue_priorities(&priorities)];
            let features = vk::PhysicalDeviceFeatures::default()
                .shader_float64(true)
                .shader_int64(true)
                .shader_int16(true);
            let mut eleven =
                vk::PhysicalDeviceVulkan11Features::default().storage_buffer16_bit_access(true);
            let mut twelve =
                vk::PhysicalDeviceVulkan12Features::default().scalar_block_layout(true);
            let device = instance.create_device(
                physical,
                &vk::DeviceCreateInfo::default()
                    .queue_create_infos(&queues)
                    .enabled_features(&features)
                    .push_next(&mut eleven)
                    .push_next(&mut twelve),
                None,
            )?;
            // The driver checks what it is given: another driver's file counts as empty.
            let cached = fs::read(folder.join("pipelines.cache")).unwrap_or_default();
            let made = |data: &[u8]| {
                let info = vk::PipelineCacheCreateInfo::default().initial_data(data);
                device.create_pipeline_cache(&info, None)
            };
            let pipelines = match made(&cached).or_else(|_| made(&[])) {
                Ok(pipelines) => pipelines,
                Err(why) => {
                    device.destroy_device(None);
                    return Err(why.into());
                }
            };
            Ok(Self {
                queues: (0..count)
                    .map(|i| Mutex::new(device.get_device_queue(family, i)))
                    .collect(),
                next_queue: AtomicUsize::new(0),
                _entry: entry,
                instance,
                physical,
                device,
                family,
                clock_mask,
                abandoned: AtomicBool::new(false),
                pipelines,
                saved: Mutex::new(cached.len()),
                folder: folder.to_owned(),
                name: properties
                    .device_name_as_c_str()
                    .map_or_else(|_| "GPU".into(), |name| name.to_string_lossy().into_owned()),
                identity,
                limits: properties.limits,
            })
        }
    }
    /// The number of a queue for one program.
    pub(crate) fn queue(&self) -> usize {
        self.next_queue.fetch_add(1, Relaxed) % self.queues.len()
    }
    /// Submits to queue `queue`.
    pub(crate) fn submit(
        &self,
        queue: usize,
        commands: vk::CommandBuffer,
        fence: vk::Fence,
    ) -> Result<(), Error> {
        let queue = self.queues[queue].lock().expect("a queue's lock");
        self.available()?;
        // SAFETY: the caller recorded `commands` and waits for `fence`; the lock keeps others off the queue.
        unsafe {
            self.device.queue_submit(
                *queue,
                &[vk::SubmitInfo::default().command_buffers(&[commands])],
                fence,
            )?;
        }
        Ok(())
    }
    /// Keeps what the driver compiled for the next start.
    pub(crate) fn save_pipelines(&self) {
        let mut saved = self.saved.lock().expect("the cache's lock");
        // SAFETY: the cache lives as long as the device.
        let Ok(data) = (unsafe { self.device.get_pipeline_cache_data(self.pipelines) }) else {
            return;
        };
        if data.len() != *saved && crate::proof::write(&self.folder, "pipelines.cache", &data) {
            *saved = data.len();
        }
    }
    pub(crate) fn proof(&self, program: u64) -> crate::ProgramProof {
        crate::ProgramProof::new(&self.folder, self.identity, program)
    }

    pub(crate) fn buffer(self: &Arc<Self>, size: u64, host: bool) -> Result<Buffer, Error> {
        if size > u64::from(self.limits.max_storage_buffer_range) {
            return Err(format!("a buffer of {size} bytes is too long for this device").into());
        }
        let wanted = if host {
            vk::MemoryPropertyFlags::HOST_VISIBLE
                | vk::MemoryPropertyFlags::HOST_COHERENT
                | vk::MemoryPropertyFlags::HOST_CACHED
        } else {
            vk::MemoryPropertyFlags::DEVICE_LOCAL
        };
        // SAFETY: as `open`; the memory fits the buffer, and host memory is mapped whole.
        unsafe {
            let usage = vk::BufferUsageFlags::STORAGE_BUFFER
                | vk::BufferUsageFlags::INDIRECT_BUFFER
                | vk::BufferUsageFlags::TRANSFER_SRC
                | vk::BufferUsageFlags::TRANSFER_DST;
            let handle = self.device.create_buffer(
                &vk::BufferCreateInfo::default().size(size).usage(usage),
                None,
            )?;
            // From here on `Drop` cleans up; freeing no memory is allowed.
            let mut buffer = Buffer {
                gpu: self.clone(),
                handle,
                memory: vk::DeviceMemory::null(),
                size,
                mapped: std::ptr::null_mut(),
            };
            let needs = self.device.get_buffer_memory_requirements(handle);
            let types = self
                .instance
                .get_physical_device_memory_properties(self.physical);
            let kind = (types.memory_types_as_slice().iter().enumerate())
                .position(|(i, t)| {
                    needs.memory_type_bits >> i & 1 == 1 && t.property_flags.contains(wanted)
                })
                .ok_or("no such memory")? as u32;
            buffer.memory = self.device.allocate_memory(
                &vk::MemoryAllocateInfo::default()
                    .allocation_size(needs.size)
                    .memory_type_index(kind),
                None,
            )?;
            self.device.bind_buffer_memory(handle, buffer.memory, 0)?;
            if host {
                let flags = vk::MemoryMapFlags::empty();
                buffer.mapped = self
                    .device
                    .map_memory(buffer.memory, 0, vk::WHOLE_SIZE, flags)?
                    .cast();
            }
            Ok(buffer)
        }
    }
    /// Everything before is done, and seen by everything after and by the host.
    ///
    /// # Safety
    /// `commands` is being recorded.
    pub(crate) unsafe fn barrier(&self, commands: vk::CommandBuffer) {
        let stages = vk::PipelineStageFlags::COMPUTE_SHADER | vk::PipelineStageFlags::TRANSFER;
        let written = vk::AccessFlags::SHADER_WRITE | vk::AccessFlags::TRANSFER_WRITE;
        let barrier = [vk::MemoryBarrier::default()
            .src_access_mask(written)
            .dst_access_mask(
                written
                    | vk::AccessFlags::SHADER_READ
                    | vk::AccessFlags::TRANSFER_READ
                    | vk::AccessFlags::INDIRECT_COMMAND_READ
                    | vk::AccessFlags::HOST_READ,
            )];
        // SAFETY: the caller's.
        unsafe {
            self.device.cmd_pipeline_barrier(
                commands,
                stages,
                stages | vk::PipelineStageFlags::DRAW_INDIRECT | vk::PipelineStageFlags::HOST,
                vk::DependencyFlags::empty(),
                &barrier,
                &[],
                &[],
            );
        }
    }
}

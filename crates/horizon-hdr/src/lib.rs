//! HDR metadata for the swapchain: the Vulkan calls the game crate, which
//! forbids unsafe code, can't make itself. wgpu sets no HDR metadata, and
//! without it a compositor may clip or tone-map everything above 1.0 (80 nits)
//! of an scRGB swapchain.

pub mod vulkan_interop;
#[cfg(target_os = "linux")]
pub mod wayland;

/// Opens a Vulkan device with `VK_EXT_hdr_metadata` too, when the GPU offers
/// it, so [`set_metadata`] can tell the compositor the real peak brightness.
/// `None` leaves opening to wgpu.
#[cfg(not(target_vendor = "apple"))]
pub fn open_vulkan_device(
    adapter: &wgpu::Adapter,
    desc: &wgpu::DeviceDescriptor<'_>,
) -> Option<Result<(wgpu::Device, wgpu::Queue), wgpu::RequestDeviceError>> {
    use wgpu::hal::api::Vulkan;
    let open = {
        // Safety: only read and opened from here; dropped before wgpu takes it back.
        let hal = unsafe { adapter.as_hal::<Vulkan>() }?;
        let instance = hal.shared_instance().raw_instance();
        // Safety: the adapter's own physical device on its own instance.
        let offered =
            unsafe { instance.enumerate_device_extension_properties(hal.raw_physical_device()) }
                .ok()?
                .iter()
                .any(|e| e.extension_name_as_c_str() == Ok(ash::ext::hdr_metadata::NAME));
        if !offered {
            return None;
        }
        // Safety: what wgpu's own request_device does, with one more extension.
        unsafe {
            hal.open_with_callback(
                desc.required_features,
                &desc.required_limits,
                &desc.memory_hints,
                Some(Box::new(
                    |args: wgpu::hal::vulkan::CreateDeviceCallbackArgs| {
                        args.extensions.push(ash::ext::hdr_metadata::NAME);
                    },
                )),
            )
        }
        .ok()?
    };
    // Safety: opened from this adapter with exactly `desc`'s features.
    Some(unsafe { adapter.create_device_from_hal(open, desc) })
}

/// Whether a desktop GL 4.3+ adapter can submit an indexed indirect list in one call.
#[cfg(not(target_vendor = "apple"))]
pub fn gl_multi_draw(adapter: &wgpu::Adapter) -> bool {
    // Safety: only read a cached capability while holding the adapter guard.
    unsafe { adapter.as_hal::<wgpu::hal::api::Gles>() }
        .is_some_and(|gl| gl.supports_core_multi_draw())
}

/// The most draws one indirect multi-draw may hold on this Vulkan adapter and still be one
/// command: `maxDrawIndirectCount` with the `multiDrawIndirect` feature, 0 without it. Past that,
/// or without it, wgpu-hal issues one `vkCmdDrawIndexedIndirect` per draw
/// (`third_party/wgpu-hal/src/vulkan/command.rs`), and wgpu reports neither. `None` off Vulkan.
#[cfg(not(target_vendor = "apple"))]
pub fn vulkan_multi_draw_limit(adapter: &wgpu::Adapter) -> Option<u32> {
    use wgpu::hal::api::Vulkan;
    // Safety: only read from here; dropped before wgpu takes the adapter back.
    let hal = unsafe { adapter.as_hal::<Vulkan>() }?;
    let instance = hal.shared_instance().raw_instance();
    let device = hal.raw_physical_device();
    // Safety: the adapter's own physical device on its own instance.
    if unsafe { instance.get_physical_device_features(device) }.multi_draw_indirect == 0 {
        return Some(0);
    }
    // Safety: as above.
    let limits = unsafe { instance.get_physical_device_properties(device) }.limits;
    Some(limits.max_draw_indirect_count)
}

/// wgpu's opt-in to its `EXPERIMENTAL_*` features, which the crates that forbid unsafe code
/// can't give: hardware ray queries (`gfx/rt/query.rs`) and hardware mesh shaders
/// (`gfx/mesh_shader.rs`), asked for only when the player turns them on.
pub fn experimental_features() -> wgpu::ExperimentalFeatures {
    // Safety: wgpu warns that its experimental features may have bugs that reach undefined
    // behaviour through safe calls. Horizon accepts that only on explicit request.
    unsafe { wgpu::ExperimentalFeatures::enabled() }
}

/// While this is held, Metal compiles shaders on every core. On its own it keeps to a few compilers
/// at a time (two on a 20-thread iMac Pro) and leaves the rest to the app. That suits a game in
/// play, but a first start waits for a few hundred shaders before the window shows anything. Hold it
/// only while there is nothing to draw, and one at a time: a GPU has a single switch for this, and the
/// first guard to go turns it off. Does nothing before macOS 13.3 or on another system.
#[must_use = "Metal goes back to a few compilers when this is dropped"]
pub struct CompileOnAllCores(Option<wgpu::Device>);
impl CompileOnAllCores {
    pub fn new(device: &wgpu::Device) -> Self {
        Self(maximize_compilation(device, true).then(|| device.clone()))
    }
}
impl Drop for CompileOnAllCores {
    fn drop(&mut self) {
        if let Some(device) = &self.0 {
            maximize_compilation(device, false);
        }
    }
}

/// Sets `MTLDevice.shouldMaximizeConcurrentCompilation`, and says whether there is one to set.
#[cfg(target_os = "macos")]
fn maximize_compilation(device: &wgpu::Device, on: bool) -> bool {
    use objc2_metal::MTLDevice as _;
    if !objc2::available!(macos = 13.3) {
        return false;
    }
    // Safety: wgpu keeps the device alive while this guard lives, and only the switch is set.
    let Some(hal) = (unsafe { device.as_hal::<wgpu::hal::api::Metal>() }) else {
        return false;
    };
    hal.raw_device().setShouldMaximizeConcurrentCompilation(on);
    true
}
#[cfg(not(target_os = "macos"))]
fn maximize_compilation(_: &wgpu::Device, _: bool) -> bool {
    false
}

/// Tells the compositor, through `VK_EXT_hdr_metadata`, that the swapchain's
/// content is BT.709, peaks at `peak` nits and is no darker than `black`. Needs a
/// device from `open_vulkan_device` and a configured surface; does nothing otherwise.
pub fn set_metadata(device: &wgpu::Device, surface: &wgpu::Surface<'_>, peak: f32, black: f32) {
    #[cfg(not(target_vendor = "apple"))]
    {
        use wgpu::hal::api::Vulkan;
        // Safety: read-only access to handles wgpu keeps alive while these guards live.
        let (Some(hal_device), Some(hal_surface)) =
            (unsafe { device.as_hal::<Vulkan>() }, unsafe {
                surface.as_hal::<Vulkan>()
            })
        else {
            return;
        };
        if !hal_device
            .enabled_device_extensions()
            .contains(&ash::ext::hdr_metadata::NAME)
        {
            return;
        }
        let Some(swapchain) = hal_surface.raw_native_swapchain() else {
            return;
        };
        let loader = ash::ext::hdr_metadata::Device::new(
            hal_device.shared_instance().raw_instance(),
            hal_device.raw_device(),
        );
        // Safety: a live swapchain of this device, one metadata entry for it.
        unsafe { loader.set_hdr_metadata(&[swapchain], &[metadata(peak, black)]) };
    }
    #[cfg(target_vendor = "apple")]
    let _ = (device, surface, peak, black);
}

#[cfg(not(target_vendor = "apple"))]
fn metadata(peak: f32, black: f32) -> ash::vk::HdrMetadataEXT<'static> {
    let xy = |x, y| ash::vk::XYColorEXT { x, y };
    ash::vk::HdrMetadataEXT::default()
        .display_primary_red(xy(0.64, 0.33))
        .display_primary_green(xy(0.30, 0.60))
        .display_primary_blue(xy(0.15, 0.06))
        .white_point(xy(0.3127, 0.3290))
        .max_luminance(peak)
        .min_luminance(black)
        .max_content_light_level(peak)
        // Unknown (CTA-861.3): the game can't know a frame's average ahead of it, and
        // sky or snow can average above paper white; a display may dim against a low one.
        .max_frame_average_light_level(0.0)
}

/// Creates an empty driver-managed [`wgpu::PipelineCache`] when `device` supports
/// `PIPELINE_CACHE`. Safe because `data: None` passes no untrusted serialized cache bytes.
pub fn empty_pipeline_cache(
    device: &wgpu::Device,
    label: Option<&str>,
) -> Option<wgpu::PipelineCache> {
    if !device.features().contains(wgpu::Features::PIPELINE_CACHE) {
        return None;
    }
    // Safety: `data: None` with `fallback: true` allocates a fresh driver-managed cache
    // without loading any untrusted bytes.
    Some(unsafe {
        device.create_pipeline_cache(&wgpu::PipelineCacheDescriptor {
            label,
            data: None,
            fallback: true,
        })
    })
}

#[cfg(all(test, not(target_vendor = "apple")))]
mod tests {
    #[test]
    fn the_frame_average_is_sent_as_unknown() {
        let m = super::metadata(1000.0, 0.05);
        assert_eq!(m.max_frame_average_light_level, 0.0);
        assert_eq!(m.max_content_light_level, 1000.0);
        assert_eq!(m.max_luminance, 1000.0);
        assert_eq!(m.min_luminance, 0.05);
    }
}

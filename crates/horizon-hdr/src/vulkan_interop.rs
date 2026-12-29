//! Bounded, opt-in Vulkan extension negotiation and raw handle interop for native mods
//! (external upscalers, OpenXR). All `unsafe` Vulkan/wgpu-hal calls live strictly inside this
//! module so `horizon-client-render` keeps `#![forbid(unsafe_code)]`.

#[cfg(not(target_vendor = "apple"))]
use std::ffi::{CStr, CString};
use std::sync::{Mutex, OnceLock};

/// Maximum number of extra instance or device extensions accepted from mods.
#[cfg(any(not(target_vendor = "apple"), test))]
const MAX_EXTRA_EXTENSIONS: usize = 64;
/// Maximum byte length of a single Vulkan extension name (`VK_MAX_EXTENSION_NAME_SIZE` is 256).
#[cfg(any(not(target_vendor = "apple"), test))]
const MAX_EXTENSION_NAME_BYTES: usize = 256;

/// Device extensions that alter `wgpu-hal` allocator or feature expectations when appended
/// post-hoc after `physical_device_features` has already been queried
/// (`third_party/wgpu-hal/src/vulkan/adapter.rs`), unless `wgpu-hal` itself enabled them.
///
/// `VK_KHR_buffer_device_address` is not one: it is opened with its feature
/// ([`open_vulkan_device_with_extensions`]), as `wgpu-hal` does for ray tracing.
#[cfg(any(not(target_vendor = "apple"), test))]
const DENYLISTED_POSTHOC_DEVICE_EXTENSIONS: &[&str] = &["VK_EXT_buffer_device_address"];

/// Callback signature for selecting a Vulkan physical device (`VkPhysicalDevice` as `u64`)
/// given a raw `VkInstance` (`u64`), e.g. for OpenXR runtime GPU affinity (`#18325`).
pub type PickAdapterFn = fn(instance: u64) -> Option<u64>;

/// Extra Vulkan extensions actually granted when creating the instance and device.
#[non_exhaustive]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VulkanGranted {
    pub instance_extensions: Vec<String>,
    pub device_extensions: Vec<String>,
}

/// Raw Vulkan handles for an active `wgpu::Device`, represented as opaque `u64` Vulkan handle
/// values (`VkInstance`, `VkPhysicalDevice`, `VkDevice`, `VkQueue`) plus queue indices and
/// `vkGetInstanceProcAddr` function pointer.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VulkanDeviceHandles {
    pub instance: u64,
    pub physical_device: u64,
    pub device: u64,
    pub queue: u64,
    pub queue_family_index: u32,
    pub queue_index: u32,
    pub get_instance_proc_addr: u64,
    pub instance_api_version: u32,
    pub enabled_instance_extensions: Vec<String>,
    pub enabled_device_extensions: Vec<String>,
}

/// Raw Vulkan `VkImage` handle (`u64`) and `wgpu::TextureFormat` for a `wgpu::Texture`.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VulkanTextureHandle {
    pub image: u64,
    pub format: wgpu::TextureFormat,
}

static GRANTED: OnceLock<Mutex<VulkanGranted>> = OnceLock::new();

fn granted_lock() -> &'static Mutex<VulkanGranted> {
    GRANTED.get_or_init(|| Mutex::new(VulkanGranted::default()))
}

#[cfg(not(target_vendor = "apple"))]
fn record_granted_instance(exts: Vec<String>) {
    if let Ok(mut guard) = granted_lock().lock() {
        guard.instance_extensions = exts;
    }
}

#[cfg(not(target_vendor = "apple"))]
fn record_granted_device(instance_exts: Vec<String>, device_exts: Vec<String>) {
    if let Ok(mut guard) = granted_lock().lock() {
        if !instance_exts.is_empty() {
            guard.instance_extensions = instance_exts;
        }
        guard.device_extensions = device_exts;
    }
}

/// Returns the Vulkan instance and device extensions granted on startup.
pub fn granted_extensions() -> VulkanGranted {
    granted_lock().lock().map(|g| g.clone()).unwrap_or_default()
}

/// Validate and deduplicate requested Vulkan extension names:
/// - Rejects empty strings, embedded NULs, non-ASCII, whitespace, and control characters.
/// - Rejects names longer than `MAX_EXTENSION_NAME_BYTES`.
/// - Caps the returned list at `MAX_EXTRA_EXTENSIONS`.
#[cfg(any(not(target_vendor = "apple"), test))]
pub(crate) fn validate_extension_names(names: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for raw in names {
        if out.len() >= MAX_EXTRA_EXTENSIONS {
            log::warn!(
                "Horizon Vulkan interop: ignoring extension '{raw}' (limit {MAX_EXTRA_EXTENSIONS})"
            );
            break;
        }
        if raw.is_empty()
            || raw.len() > MAX_EXTENSION_NAME_BYTES
            || !raw.bytes().all(|b| b.is_ascii_graphic() && b != b'\0')
        {
            log::warn!("Horizon Vulkan interop: ignoring invalid extension name '{raw}'");
            continue;
        }
        if !out.iter().any(|existing| existing == raw) {
            out.push(raw.clone());
        }
    }
    out
}

/// Filter out device extensions that are unsafe to append post-hoc after
/// `wgpu-hal` has already evaluated `physical_device_features`.
#[cfg(any(not(target_vendor = "apple"), test))]
pub(crate) fn filter_posthoc_device_extensions(names: &[String]) -> Vec<String> {
    let validated = validate_extension_names(names);
    let mut out = Vec::with_capacity(validated.len());
    for name in validated {
        if DENYLISTED_POSTHOC_DEVICE_EXTENSIONS.contains(&name.as_str()) {
            log::warn!(
                "Horizon Vulkan interop: ignoring post-hoc device extension '{name}' \
                 (requires matching feature struct before wgpu-hal device open)"
            );
            continue;
        }
        out.push(name);
    }
    out
}

/// Bounded interning pool for validated, loader/device-offered extension names.
/// Only extensions that actually exist on the active Vulkan loader or physical device are
/// interned here, preventing unbounded memory growth from arbitrary mod strings.
#[cfg(not(target_vendor = "apple"))]
fn intern_offered_cstr(name: &str) -> Option<&'static CStr> {
    static POOL: OnceLock<Mutex<Vec<&'static CStr>>> = OnceLock::new();
    let pool = POOL.get_or_init(|| Mutex::new(Vec::new()));
    let mut guard = pool.lock().ok()?;
    if let Some(&existing) = guard.iter().find(|c| c.to_str() == Ok(name)) {
        return Some(existing);
    }
    if guard.len() >= MAX_EXTRA_EXTENSIONS * 2 {
        return None;
    }
    let cstr = CString::new(name).ok()?;
    let leaked: &'static CStr = Box::leak(cstr.into_boxed_c_str());
    guard.push(leaked);
    Some(leaked)
}

/// Creates a Vulkan `wgpu::Instance` with validated, loader-offered `extra_instance_extensions`
/// enabled alongside `wgpu-hal`'s own extensions. Returns `None` when no extra extensions are
/// requested or if Vulkan instance initialization fails (caller falls back to `wgpu::Instance::new`).
#[cfg(not(target_vendor = "apple"))]
pub fn create_vulkan_instance(
    desc: &wgpu::InstanceDescriptor,
    extra_instance_extensions: &[String],
) -> Option<wgpu::Instance> {
    use wgpu::hal::api::Vulkan;
    use wgpu::rwh::HasDisplayHandle;

    let validated = validate_extension_names(extra_instance_extensions);
    if validated.is_empty() {
        return None;
    }
    let display = desc.display.as_ref().and_then(|d| d.display_handle().ok());
    let hal_desc = wgpu::hal::InstanceDescriptor {
        name: "Horizon",
        flags: desc.flags,
        memory_budget_thresholds: desc.memory_budget_thresholds,
        backend_options: desc.backend_options.clone(),
        telemetry: None,
        display,
    };
    let granted_names = std::sync::Arc::new(Mutex::new(Vec::<String>::new()));
    let granted_ref = granted_names.clone();
    // Safety: callback only appends validated instance extensions actually enumerated by
    // `vkEnumerateInstanceExtensionProperties`, never removes wgpu-hal's own extensions.
    let hal_instance = unsafe {
        wgpu::hal::vulkan::Instance::init_with_callback(
            &hal_desc,
            Some(Box::new(
                move |args: wgpu::hal::vulkan::CreateInstanceCallbackArgs| {
                    let Ok(props) = args.entry.enumerate_instance_extension_properties(None) else {
                        return;
                    };
                    let mut granted = Vec::new();
                    for name in &validated {
                        let offered = props.iter().any(|p| {
                            p.extension_name_as_c_str()
                                .ok()
                                .and_then(|c| c.to_str().ok())
                                == Some(name.as_str())
                        });
                        if !offered {
                            log::warn!(
                                "Horizon Vulkan interop: requested instance extension '{name}' is not offered"
                            );
                            continue;
                        }
                        let already = args
                            .extensions
                            .iter()
                            .any(|c| c.to_str() == Ok(name.as_str()));
                        if already {
                            granted.push(name.clone());
                            continue;
                        }
                        if let Some(cstr) = intern_offered_cstr(name) {
                            args.extensions.push(cstr);
                            granted.push(name.clone());
                        }
                    }
                    if let Ok(mut guard) = granted_ref.lock() {
                        *guard = granted;
                    }
                },
            )),
        )
    };
    match hal_instance {
        Ok(inst) => {
            if let Ok(guard) = granted_names.lock() {
                record_granted_instance(guard.clone());
            }
            // Safety: `inst` was just created cleanly by `wgpu_hal::vulkan::Instance::init_with_callback`
            // and is handed exclusively to `wgpu::Instance::from_hal`.
            Some(unsafe { wgpu::Instance::from_hal::<Vulkan>(inst) })
        }
        Err(err) => {
            log::warn!(
                "Horizon Vulkan interop: creating instance with extra extensions failed ({err}); \
                 falling back to default wgpu instance"
            );
            None
        }
    }
}

#[cfg(target_vendor = "apple")]
pub fn create_vulkan_instance(
    _desc: &wgpu::InstanceDescriptor,
    _extra_instance_extensions: &[String],
) -> Option<wgpu::Instance> {
    None
}

/// Returns the raw `VkInstance` handle (`u64`) for a Vulkan `wgpu::Instance`, or `None` on
/// non-Vulkan backends / macOS.
#[cfg(not(target_vendor = "apple"))]
pub fn instance_raw_handle(instance: &wgpu::Instance) -> Option<u64> {
    use ash::vk::Handle;
    use wgpu::hal::api::Vulkan;
    // Safety: read-only access to the `wgpu_hal::vulkan::Instance` owned by `instance`.
    let hal = unsafe { instance.as_hal::<Vulkan>() }?;
    Some(hal.shared_instance().raw_instance().handle().as_raw())
}

/// Returns the swapchain kind resolved for a Vulkan instance, or `None` for another backend.
#[cfg(not(target_vendor = "apple"))]
pub fn instance_swapchain_kind(instance: &wgpu::Instance) -> Option<wgpu::VulkanSwapchainKind> {
    use wgpu::hal::api::Vulkan;
    // Safety: read-only access to the `wgpu_hal::vulkan::Instance` owned by `instance`.
    let hal = unsafe { instance.as_hal::<Vulkan>() }?;
    Some(hal.swapchain_kind())
}

#[cfg(target_vendor = "apple")]
pub fn instance_swapchain_kind(_instance: &wgpu::Instance) -> Option<wgpu::VulkanSwapchainKind> {
    None
}

#[cfg(target_vendor = "apple")]
pub fn instance_raw_handle(_instance: &wgpu::Instance) -> Option<u64> {
    None
}

/// Returns the raw `VkPhysicalDevice` handle (`u64`) for a Vulkan `wgpu::Adapter`, or `None` on
/// non-Vulkan backends / macOS.
#[cfg(not(target_vendor = "apple"))]
pub fn adapter_physical_device(adapter: &wgpu::Adapter) -> Option<u64> {
    use ash::vk::Handle;
    use wgpu::hal::api::Vulkan;
    // Safety: read-only access to the `wgpu_hal::vulkan::Adapter` borrowed from `adapter`.
    let hal = unsafe { adapter.as_hal::<Vulkan>() }?;
    Some(hal.raw_physical_device().as_raw())
}

#[cfg(target_vendor = "apple")]
pub fn adapter_physical_device(_adapter: &wgpu::Adapter) -> Option<u64> {
    None
}

/// Opens a Vulkan device with `VK_EXT_hdr_metadata` (when offered) plus any validated,
/// denylist-checked, device-offered `extra_device_extensions`.
///
/// If opening with extra mod extensions fails, falls back to [`crate::open_vulkan_device`] so
/// `VK_EXT_hdr_metadata` is preserved.
///
/// `VK_KHR_buffer_device_address`, which vendor SDKs need, comes with its `bufferDeviceAddress`
/// feature: `wgpu-hal` turns both on with ray queries only, and reads from the extension that
/// its memory may have device addresses.
#[cfg(not(target_vendor = "apple"))]
pub fn open_vulkan_device_with_extensions(
    adapter: &wgpu::Adapter,
    desc: &wgpu::DeviceDescriptor<'_>,
    extra_device_extensions: &[String],
) -> Option<Result<(wgpu::Device, wgpu::Queue), wgpu::RequestDeviceError>> {
    use wgpu::hal::api::Vulkan;

    let filtered = filter_posthoc_device_extensions(extra_device_extensions);
    if filtered.is_empty() {
        let res = crate::open_vulkan_device(adapter, desc);
        if let Some(Ok((ref device, _))) = res {
            record_granted_from_device(device);
        }
        return res;
    }

    // Vulkan requires the feature wherever the extension is offered.
    let mut addresses =
        ash::vk::PhysicalDeviceBufferDeviceAddressFeatures::default().buffer_device_address(true);
    let open = {
        let mut addresses = Some(&mut addresses);
        // Safety: only read and opened from here; dropped before wgpu takes ownership.
        let hal = unsafe { adapter.as_hal::<Vulkan>() }?;
        let instance = hal.shared_instance().raw_instance();
        // Safety: the adapter's own physical device on its own instance.
        let props =
            unsafe { instance.enumerate_device_extension_properties(hal.raw_physical_device()) }
                .ok()?;
        let hdr_offered = props
            .iter()
            .any(|e| e.extension_name_as_c_str() == Ok(ash::ext::hdr_metadata::NAME));
        let mut extra_cstrs: Vec<&'static CStr> = Vec::new();
        for name in &filtered {
            let offered = props.iter().any(|e| {
                e.extension_name_as_c_str()
                    .ok()
                    .and_then(|c| c.to_str().ok())
                    == Some(name.as_str())
            });
            if !offered {
                log::warn!(
                    "Horizon Vulkan interop: requested device extension '{name}' is not offered"
                );
                continue;
            }
            if let Some(cstr) = intern_offered_cstr(name) {
                extra_cstrs.push(cstr);
            }
        }
        if !hdr_offered && extra_cstrs.is_empty() {
            return None;
        }
        // Safety: opens the HAL device with `desc`'s features/limits and appends only
        // validated, offered, non-denylisted extensions without removing wgpu-hal's own. The
        // address feature is chained only where wgpu-hal does not chain it itself.
        unsafe {
            hal.open_with_callback(
                desc.required_features,
                &desc.required_limits,
                &desc.memory_hints,
                Some(Box::new(
                    move |args: wgpu::hal::vulkan::CreateDeviceCallbackArgs| {
                        if hdr_offered && !args.extensions.contains(&ash::ext::hdr_metadata::NAME) {
                            args.extensions.push(ash::ext::hdr_metadata::NAME);
                        }
                        for cstr in &extra_cstrs {
                            if args.extensions.contains(cstr) {
                                continue;
                            }
                            args.extensions.push(cstr);
                            if *cstr == ash::khr::buffer_device_address::NAME
                                && let Some(addresses) = addresses.take()
                            {
                                let info = std::mem::take(args.create_info);
                                *args.create_info = info.push_next(addresses);
                            }
                        }
                    },
                )),
            )
        }
    };

    match open {
        Ok(opened) => {
            // Safety: opened from this adapter with `desc`'s exact features/limits.
            let res = unsafe { adapter.create_device_from_hal(opened, desc) };
            match res {
                Ok((device, queue)) => {
                    record_granted_from_device(&device);
                    Some(Ok((device, queue)))
                }
                Err(err) => {
                    log::warn!(
                        "Horizon Vulkan interop: create_device_from_hal with extra extensions failed ({err}); \
                         falling back to baseline open_vulkan_device"
                    );
                    let fallback = crate::open_vulkan_device(adapter, desc);
                    if let Some(Ok((ref device, _))) = fallback {
                        record_granted_from_device(device);
                    }
                    fallback
                }
            }
        }
        Err(err) => {
            log::warn!(
                "Horizon Vulkan interop: open_with_callback with extra extensions failed ({err}); \
                 falling back to baseline open_vulkan_device"
            );
            let fallback = crate::open_vulkan_device(adapter, desc);
            if let Some(Ok((ref device, _))) = fallback {
                record_granted_from_device(device);
            }
            fallback
        }
    }
}

#[cfg(target_vendor = "apple")]
pub fn open_vulkan_device_with_extensions(
    _adapter: &wgpu::Adapter,
    _desc: &wgpu::DeviceDescriptor<'_>,
    _extra_device_extensions: &[String],
) -> Option<Result<(wgpu::Device, wgpu::Queue), wgpu::RequestDeviceError>> {
    None
}

#[cfg(not(target_vendor = "apple"))]
pub fn record_granted_from_device(device: &wgpu::Device) {
    use wgpu::hal::api::Vulkan;
    // Safety: read-only access while `device` is alive.
    if let Some(hal) = unsafe { device.as_hal::<Vulkan>() } {
        let inst = hal
            .shared_instance()
            .extensions()
            .iter()
            .filter_map(|c| c.to_str().ok().map(str::to_owned))
            .collect();
        let dev = hal
            .enabled_device_extensions()
            .iter()
            .filter_map(|c| c.to_str().ok().map(str::to_owned))
            .collect();
        record_granted_device(inst, dev);
    }
}

#[cfg(target_vendor = "apple")]
pub fn record_granted_from_device(_device: &wgpu::Device) {}

/// Extracts raw Vulkan handles for a live Vulkan `wgpu::Device`.
/// Returns `None` on non-Vulkan backends or macOS.
///
/// The returned handles remain valid only while `device` is alive; mods must never destroy them.
#[cfg(not(target_vendor = "apple"))]
pub fn device_handles(device: &wgpu::Device) -> Option<VulkanDeviceHandles> {
    use ash::vk::Handle;
    use wgpu::hal::api::Vulkan;
    // Safety: read-only access to Vulkan handles owned by `device`.
    let hal = unsafe { device.as_hal::<Vulkan>() }?;
    let shared_instance = hal.shared_instance();
    let get_instance_proc_addr =
        shared_instance.entry().static_fn().get_instance_proc_addr as usize as u64;
    let enabled_instance_extensions = shared_instance
        .extensions()
        .iter()
        .filter_map(|c| c.to_str().ok().map(str::to_owned))
        .collect();
    let enabled_device_extensions = hal
        .enabled_device_extensions()
        .iter()
        .filter_map(|c| c.to_str().ok().map(str::to_owned))
        .collect();
    Some(VulkanDeviceHandles {
        instance: shared_instance.raw_instance().handle().as_raw(),
        physical_device: hal.raw_physical_device().as_raw(),
        device: hal.raw_device().handle().as_raw(),
        queue: hal.raw_queue().as_raw(),
        queue_family_index: hal.queue_family_index(),
        queue_index: hal.queue_index(),
        get_instance_proc_addr,
        instance_api_version: shared_instance.instance_api_version(),
        enabled_instance_extensions,
        enabled_device_extensions,
    })
}

#[cfg(target_vendor = "apple")]
pub fn device_handles(_device: &wgpu::Device) -> Option<VulkanDeviceHandles> {
    None
}

/// Extracts the raw `VkImage` handle (`u64`) and format for a live Vulkan `wgpu::Texture`.
/// Returns `None` on non-Vulkan backends or macOS.
///
/// The returned handle remains valid only while `texture` is alive; mods must never destroy it.
#[cfg(not(target_vendor = "apple"))]
pub fn texture_handle(texture: &wgpu::Texture) -> Option<VulkanTextureHandle> {
    use ash::vk::Handle;
    use wgpu::hal::api::Vulkan;
    // Safety: read-only access to the `VkImage` owned by `texture`.
    let hal = unsafe { texture.as_hal::<Vulkan>() }?;
    // Safety: handle is only read and returned as an opaque `u64`; ownership stays with `texture`.
    let image = unsafe { hal.raw_handle() }.as_raw();
    Some(VulkanTextureHandle {
        image,
        format: texture.format(),
    })
}

#[cfg(target_vendor = "apple")]
pub fn texture_handle(_texture: &wgpu::Texture) -> Option<VulkanTextureHandle> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_validation_rejects_invalid_and_deduplicates() {
        let inputs = vec![
            "".to_owned(),
            "VK_KHR_swapchain".to_owned(),
            "VK_KHR_swapchain".to_owned(),
            "bad space".to_owned(),
            "bad\0nul".to_owned(),
            "non_ascii_ü".to_owned(),
            "x".repeat(MAX_EXTENSION_NAME_BYTES + 1),
            "VK_KHR_external_semaphore".to_owned(),
        ];
        assert_eq!(
            validate_extension_names(&inputs),
            vec![
                "VK_KHR_swapchain".to_owned(),
                "VK_KHR_external_semaphore".to_owned(),
            ]
        );
    }

    #[test]
    fn extension_validation_caps_count() {
        let inputs: Vec<String> = (0..100).map(|i| format!("VK_EXT_test_{i}")).collect();
        let validated = validate_extension_names(&inputs);
        assert_eq!(validated.len(), MAX_EXTRA_EXTENSIONS);
    }

    #[test]
    fn denylist_blocks_the_buffer_device_address_without_a_feature_of_its_own() {
        let inputs = vec![
            "VK_KHR_buffer_device_address".to_owned(),
            "VK_EXT_buffer_device_address".to_owned(),
            "VK_KHR_external_memory".to_owned(),
        ];
        assert_eq!(
            filter_posthoc_device_extensions(&inputs),
            vec![
                "VK_KHR_buffer_device_address".to_owned(),
                "VK_KHR_external_memory".to_owned()
            ]
        );
    }

    #[cfg(not(target_vendor = "apple"))]
    #[test]
    fn intern_pool_reuses_static_cstr_pointer() {
        let a = intern_offered_cstr("VK_KHR_external_memory").unwrap();
        let b = intern_offered_cstr("VK_KHR_external_memory").unwrap();
        assert_eq!(a.as_ptr(), b.as_ptr());
    }
}

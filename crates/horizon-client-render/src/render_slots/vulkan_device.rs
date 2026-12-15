//! Native-only renderer slot for Vulkan extension negotiation, adapter affinity (e.g.
//! OpenXR `#18325`), and bounded raw handle accessors. Zero `unsafe` code here; all raw Vulkan
//! calls live in `horizon-hdr::vulkan_interop`.

use std::sync::OnceLock;

pub use horizon_hdr::vulkan_interop::{
    PickAdapterFn, VulkanDeviceHandles, VulkanGranted, VulkanTextureHandle, device_handles,
    granted_extensions, texture_handle,
};

/// Additive, non-destructive request populated once on Vulkan startup by native mods via
/// `vulkan_device_request`.
#[non_exhaustive]
#[derive(Clone, Debug, Default)]
pub struct VulkanDeviceRequest {
    instance_extensions: Vec<String>,
    device_extensions: Vec<String>,
    adapter_picker: Option<PickAdapterFn>,
}

impl VulkanDeviceRequest {
    /// Request an additional Vulkan instance extension (additive and deduplicated).
    pub fn request_instance_extension(&mut self, name: impl Into<String>) {
        let name = name.into();
        if !name.is_empty() && !self.instance_extensions.iter().any(|e| e == &name) {
            self.instance_extensions.push(name);
        }
    }

    /// Request an additional Vulkan device extension (additive and deduplicated).
    pub fn request_device_extension(&mut self, name: impl Into<String>) {
        let name = name.into();
        if !name.is_empty() && !self.device_extensions.iter().any(|e| e == &name) {
            self.device_extensions.push(name);
        }
    }

    /// Register an adapter-picking callback (`fn(VkInstance) -> Option<VkPhysicalDevice>`),
    /// e.g. for OpenXR runtime GPU affinity. The first registered picker is kept; later
    /// conflicting registrations log a warning.
    pub fn set_adapter_picker(&mut self, picker: PickAdapterFn) {
        if let Some(existing) = self.adapter_picker {
            if !std::ptr::fn_addr_eq(existing, picker) {
                log::warn!(
                    "Horizon Vulkan interop: multiple mods registered a Vulkan adapter picker; \
                     keeping the first"
                );
            }
            return;
        }
        self.adapter_picker = Some(picker);
    }

    pub fn instance_extensions(&self) -> &[String] {
        &self.instance_extensions
    }

    pub fn device_extensions(&self) -> &[String] {
        &self.device_extensions
    }

    pub fn adapter_picker(&self) -> Option<PickAdapterFn> {
        self.adapter_picker
    }
}

/// The native provider's installed Vulkan device-request callback type.
pub type RequestFn = fn(&mut VulkanDeviceRequest);

static SELECT: OnceLock<fn() -> Option<RequestFn>> = OnceLock::new();
static COLLECTED: OnceLock<VulkanDeviceRequest> = OnceLock::new();

/// Install the native Vulkan device-request selector before constructing the renderer.
pub fn install(select: fn() -> Option<RequestFn>) {
    let _ = SELECT.set(select);
}

/// Collects mod Vulkan extension/adapter requests at most once on Vulkan startup and caches
/// the result across any Vulkan retries. Never invoked on non-Vulkan backends.
pub fn collect_once() -> &'static VulkanDeviceRequest {
    COLLECTED.get_or_init(|| {
        let mut req = VulkanDeviceRequest::default();
        if let Some(listener) = SELECT.get().and_then(|select| select()) {
            listener(&mut req);
        }
        req
    })
}

/// Whether a native mod hooked `vulkan_device_request`.
pub fn is_installed() -> bool {
    SELECT.get().and_then(|select| select()).is_some()
}

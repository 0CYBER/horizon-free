use horizon_client_render::render_slots::vulkan_device::{self, VulkanDeviceRequest};
use std::sync::atomic::{AtomicUsize, Ordering};

static CALLS: AtomicUsize = AtomicUsize::new(0);

fn dummy_picker(_instance: u64) -> Option<u64> {
    Some(0x1234)
}

fn on_vulkan_request(req: &mut VulkanDeviceRequest) {
    CALLS.fetch_add(1, Ordering::SeqCst);
    req.request_instance_extension("VK_KHR_external_memory_capabilities");
    req.request_instance_extension("VK_KHR_external_memory_capabilities");
    req.request_device_extension("VK_KHR_external_memory");
    req.request_device_extension("VK_KHR_external_semaphore");
    req.set_adapter_picker(dummy_picker);
}

#[test]
fn vulkan_device_request_dispatches_once_and_caches() {
    assert!(!vulkan_device::is_installed());
    vulkan_device::install(|| Some(on_vulkan_request));
    assert!(vulkan_device::is_installed());

    let first = vulkan_device::collect_once();
    let second = vulkan_device::collect_once();
    assert_eq!(CALLS.load(Ordering::SeqCst), 1);
    assert_eq!(
        first.instance_extensions(),
        &["VK_KHR_external_memory_capabilities".to_owned()]
    );
    assert_eq!(
        first.device_extensions(),
        &[
            "VK_KHR_external_memory".to_owned(),
            "VK_KHR_external_semaphore".to_owned(),
        ]
    );
    assert!(first.adapter_picker().is_some());
    assert_eq!(second.device_extensions(), first.device_extensions());
}

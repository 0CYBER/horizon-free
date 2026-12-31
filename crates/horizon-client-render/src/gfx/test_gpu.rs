//! The GPU tests' `wgpu::Instance` and adapters.

use std::sync::{Mutex, MutexGuard};

static GPU_TEST: Mutex<()> = Mutex::new(());

/// The entity vertex shader queries atlas dimensions while the celestial fragment
/// shader samples it. Inference disagrees on filterability, so use the renderer's
/// bindings for globals, atlas and lightmap, omitting the unused glint resources.
#[cfg(test)]
pub(super) fn celestial_layout(device: &wgpu::Device) -> wgpu::PipelineLayout {
    let bindings = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Celestial test bindings"),
        entries: &super::entity_binding_entries()[..5],
    });
    device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        bind_group_layouts: &[Some(&bindings)],
        ..Default::default()
    })
}

/// Serialize an entire GPU test, including driver initialization and teardown.
///
/// Bind this guard before creating any GPU objects, in the test itself rather
/// than a helper returning those objects. Locals then drop before the guard,
/// including during unwinding; one guard also covers tests opening several devices.
pub(crate) fn lock() -> MutexGuard<'static, ()> {
    GPU_TEST.lock().unwrap_or_else(|poison| poison.into_inner())
}

#[cfg(test)]
pub(crate) const REQUIRE_ADAPTER_ENV: &str = "HORIZON_GPU_TESTS_REQUIRE_ADAPTER";

#[cfg(test)]
pub(crate) fn require_adapter() -> bool {
    parse_require_adapter(std::env::var(REQUIRE_ADAPTER_ENV).ok().as_deref())
}

#[cfg(test)]
fn parse_require_adapter(value: Option<&str>) -> bool {
    value.is_some_and(|raw| {
        let raw = raw.trim();
        raw == "1" || raw.eq_ignore_ascii_case("true") || raw.eq_ignore_ascii_case("yes")
    })
}

#[cfg(test)]
/// Either panic naming the missing GPU prerequisite when
/// `HORIZON_GPU_TESTS_REQUIRE_ADAPTER=1` is set, or report `skipped: {reason}`
/// and return so the caller can skip cleanly.
pub(crate) fn skip_or_fail(reason: impl std::fmt::Display) {
    skip_or_fail_with(require_adapter(), reason);
}

#[cfg(test)]
/// Call [`skip_or_fail`] when an adapter loop ran zero iterations.
pub(crate) fn require_any_tested(tested: bool, reason: impl std::fmt::Display) {
    if !tested {
        skip_or_fail(reason);
    }
}

#[cfg(test)]
/// Return `true` when `supported` holds; otherwise call [`skip_or_fail`] and return `false`.
pub(crate) fn require_support(supported: bool, reason: impl std::fmt::Display) -> bool {
    require_support_with(require_adapter(), supported, reason)
}

#[cfg(test)]
fn require_support_with(required: bool, supported: bool, reason: impl std::fmt::Display) -> bool {
    if supported {
        return true;
    }
    skip_or_fail_with(required, reason);
    false
}

#[cfg(test)]
fn skip_or_fail_with(required: bool, reason: impl std::fmt::Display) {
    if required {
        panic!("GPU test required ({REQUIRE_ADAPTER_ENV}) but unavailable: {reason}");
    }
    eprintln!("skipped: {reason}");
}

#[cfg(test)]
/// Default setup for tests that skip when either the adapter or device is unavailable.
/// The caller must hold [`lock`] until every returned object and GPU resource drops.
pub(crate) fn optional_device() -> Option<(wgpu::Adapter, wgpu::Device, wgpu::Queue)> {
    let adapter = adapter()?;
    let (device, queue) = request_device(&adapter, &Default::default())?;
    Some((adapter, device, queue))
}

#[cfg(test)]
/// For a single selected adapter. Adapter loops defer the gate until all candidates ran.
pub(crate) fn request_device(
    adapter: &wgpu::Adapter,
    descriptor: &wgpu::DeviceDescriptor<'_>,
) -> Option<(wgpu::Device, wgpu::Queue)> {
    device_result(
        require_adapter(),
        pollster::block_on(adapter.request_device(descriptor)),
    )
}

#[cfg(test)]
fn device_result<T>(required: bool, result: Result<T, impl std::fmt::Display>) -> Option<T> {
    match result {
        Ok(pair) => Some(pair),
        Err(error) => {
            skip_or_fail_with(required, format_args!("no device: {error}"));
            None
        }
    }
}

#[cfg(test)]
/// Find an adapter with custom options, reporting an unavailable adapter without hiding other failures.
pub(crate) fn adapter_with(options: &wgpu::RequestAdapterOptions<'_, '_>) -> Option<wgpu::Adapter> {
    let instance = instance();
    let adapter = match pollster::block_on(instance.request_adapter(options)) {
        Ok(adapter) => adapter,
        Err(error @ wgpu::RequestAdapterError::NotFound { .. }) => {
            skip_or_fail(format_args!("no adapter: {error}"));
            return None;
        }
        Err(error) => panic!("GPU test adapter request failed: {error}"),
    };
    Some(adapter)
}

#[cfg(test)]
/// Find an adapter and return its owning `wgpu::Instance` (needed by `generate_report` tests).
pub(crate) fn instance_and_adapter() -> Option<(wgpu::Instance, wgpu::Adapter)> {
    let instance = instance();
    let adapter = match pollster::block_on(instance.request_adapter(&Default::default())) {
        Ok(adapter) => adapter,
        Err(error @ wgpu::RequestAdapterError::NotFound { .. }) => {
            skip_or_fail(format_args!("no adapter: {error}"));
            return None;
        }
        Err(error) => panic!("GPU test adapter request failed: {error}"),
    };
    Some((instance, adapter))
}

#[cfg(test)]
/// Find an adapter, reporting an unavailable adapter without hiding other failures.
pub(crate) fn adapter() -> Option<wgpu::Adapter> {
    adapter_with(&Default::default())
}

#[cfg(test)]
/// Check format usages before constructing a pipeline that needs them.
pub(crate) fn supports_texture_usage(
    adapter: &wgpu::Adapter,
    format: wgpu::TextureFormat,
    usage: wgpu::TextureUsages,
) -> bool {
    if adapter
        .get_texture_format_features(format)
        .allowed_usages
        .contains(usage)
    {
        return true;
    }
    let info = adapter.get_info();
    eprintln!(
        "{} / {:?} lacks {format:?} {usage:?}",
        info.name, info.backend
    );
    false
}

#[cfg(test)]
/// Naga's GLSL writer cannot lower depth textureLoad (no downlevel flag describes it).
pub(crate) fn supports_depth_load(adapter: &wgpu::Adapter) -> bool {
    let info = adapter.get_info();
    if info.backend != wgpu::Backend::Gl {
        return true;
    }
    eprintln!(
        "{} / {:?} lacks depth textureLoad in GLSL",
        info.name, info.backend
    );
    false
}

#[cfg(test)]
/// A new instance for one GPU test. On Windows it opens Vulkan and DirectX 12,
/// not OpenGL: WGL instances made and dropped from many test threads at once
/// deadlocked NVIDIA's driver, and the render tests hung most runs (#5238).
/// The game runs there on Vulkan or DirectX 12 unless neither works.
/// `WGPU_BACKEND` and the other `WGPU_*` variables still apply, as in the game.
pub(crate) fn instance() -> wgpu::Instance {
    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    if cfg!(windows) {
        descriptor.backends = wgpu::Backends::PRIMARY;
    }
    wgpu::Instance::new(descriptor.with_env())
}

/// The adapters players' shaders compile for, those this machine has: Vulkan,
/// and DirectX 12 with each of its compilers, with names for the tests' output.
/// Players' DirectX 12 compiles with FXC, part of Windows, and with DXC
/// (`dxcompiler.dll`, beside the game in the Windows x64 zip) on integrated
/// GPUs (`gfx/dx12_compiler.rs`); the two compile some shaders differently.
#[cfg(test)]
pub(crate) fn each_adapter() -> impl Iterator<Item = (wgpu::Adapter, &'static str)> {
    let adapters: Vec<_> = [
        (wgpu::Backends::VULKAN, Default::default(), "Vulkan"),
        (
            wgpu::Backends::DX12,
            wgpu::Dx12Compiler::Fxc,
            "DirectX 12, FXC",
        ),
        (
            wgpu::Backends::DX12,
            wgpu::Dx12Compiler::default_dynamic_dxc(),
            "DirectX 12, DXC",
        ),
    ]
    .into_iter()
    .filter_map(|(backends, compiler, name)| {
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = backends;
        desc.backend_options.dx12.shader_compiler = compiler;
        // Optimized as in a release build: wgpu's `DEBUG`, on in debug builds,
        // compiles DirectX 12 shaders without optimization, and hid FXC's
        // dropped test of #16168.
        desc.flags.remove(wgpu::InstanceFlags::DEBUG);
        let instance = wgpu::Instance::new(desc);
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
        Some((adapter, name))
    })
    .collect();
    each_adapter_from(require_adapter(), adapters)
}

#[cfg(test)]
fn each_adapter_from<T>(required: bool, adapters: Vec<T>) -> impl Iterator<Item = T> {
    if adapters.is_empty() {
        skip_or_fail_with(required, "no Vulkan or DirectX 12 adapter");
    }
    adapters.into_iter()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[should_panic(
        expected = "HORIZON_GPU_TESTS_REQUIRE_ADAPTER) but unavailable: no device: out of memory"
    )]
    fn device_failure_respects_required_mode() {
        assert_eq!(device_result::<()>(false, Err("out of memory")), None);
        device_result::<()>(true, Err("out of memory"));
    }

    #[test]
    fn require_adapter_env_parses_truthy_and_falsy_values() {
        assert!(!parse_require_adapter(None));
        assert!(!parse_require_adapter(Some("")));
        assert!(!parse_require_adapter(Some("0")));
        assert!(!parse_require_adapter(Some("false")));
        assert!(!parse_require_adapter(Some("no")));
        assert!(parse_require_adapter(Some("1")));
        assert!(parse_require_adapter(Some(" 1 ")));
        assert!(parse_require_adapter(Some("true")));
        assert!(parse_require_adapter(Some("TRUE")));
        assert!(parse_require_adapter(Some("yes")));
    }

    #[test]
    fn skip_or_fail_skips_cleanly_when_adapter_is_optional_and_panics_when_required() {
        let capability = "missing Rg32Sint storage write access";
        skip_or_fail_with(false, capability);

        let err = std::panic::catch_unwind(|| skip_or_fail_with(true, capability))
            .expect_err("required adapter gate must panic when capability is missing");
        let message = err
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| err.downcast_ref::<&str>().copied())
            .unwrap_or_default();
        assert!(
            message.contains(REQUIRE_ADAPTER_ENV),
            "panic message should name env var {REQUIRE_ADAPTER_ENV}: {message}"
        );
        assert!(
            message.contains(capability),
            "panic message should name missing capability: {message}"
        );
    }

    #[test]
    fn require_support_respects_required_mode() {
        let capability = "adapter lacks R32Float RENDER_ATTACHMENT | TEXTURE_BINDING";
        assert!(require_support_with(false, true, capability));
        assert!(require_support_with(true, true, capability));
        assert!(!require_support_with(false, false, capability));

        let err = std::panic::catch_unwind(|| require_support_with(true, false, capability))
            .expect_err("required adapter gate must panic when capability is unsupported");
        let message = err
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| err.downcast_ref::<&str>().copied())
            .unwrap_or_default();
        assert!(
            message.contains(REQUIRE_ADAPTER_ENV),
            "panic message should name env var {REQUIRE_ADAPTER_ENV}: {message}"
        );
        assert!(
            message.contains(capability),
            "panic message should name missing capability: {message}"
        );
    }

    #[test]
    fn each_adapter_gate_skips_when_optional_and_panics_when_required() {
        assert_eq!(each_adapter_from::<&str>(false, Vec::new()).count(), 0);
        assert_eq!(each_adapter_from(true, vec!["Vulkan"]).count(), 1);

        let err = std::panic::catch_unwind(|| {
            let _ = each_adapter_from::<&str>(true, Vec::new());
        })
        .expect_err("required adapter gate must panic when no adapters are available");
        let message = err
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| err.downcast_ref::<&str>().copied())
            .unwrap_or_default();
        assert!(
            message.contains("no Vulkan or DirectX 12 adapter"),
            "panic message should name missing adapters: {message}"
        );
    }
}

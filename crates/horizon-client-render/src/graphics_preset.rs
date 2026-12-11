//! The graphics presets: each one a fixed table of the options it sets, vanilla's and
//! Horizon's own, so that picking one gives the same settings whatever was set before.
//! Every preset turns on the optimizations that leave the picture as it is; Full
//! Performance adds the ones that change it. What no table names keeps the player's
//! choice: the display preferences (`graphics_ui`'s `touched`), Far Detail and Leaf
//! Culling, which follow the machine and the look the player picked, and Translucent
//! Batching, on unless the player turned it off.
use super::{EntityCullingMode, GpuCullingMode, ParticleCullingMode, Preset, Upscaling};
use crate::settings::Settings;

/// What differs between the presets. Every one of them also turns on entity and particle
/// culling on a worker, the block-entity caches and GPU Culling's Auto (which tries it only
/// where it makes frames faster), keeps cave culling, the sky, the fog, the weather and the
/// animated textures on, uploads meshes unthrottled and draws at a fixed resolution without
/// TAA.
struct Table {
    render_distance: i32,
    simulation_distance: i32,
    /// `options.txt`'s `renderClouds`: `false`, `fast` or `true`.
    clouds: &'static str,
    /// 0 all, 1 decreased, 2 minimal.
    particles: u8,
    entity_shadows: bool,
    biome_blend: i32,
    mipmap_levels: i32,
    entity_distance: f32,
    cutout_leaves: bool,
    weather_radius: i32,
    /// Far terrain's range in chunks; 0 is off.
    lod_distance: u32,
    opaque_ice: bool,
    resolution_scale: u32,
    fxaa: bool,
    dither_cutout_mips: bool,
}

fn table(preset: Preset) -> Option<Table> {
    Some(match preset {
        Preset::FullPerformance => Table {
            render_distance: 6,
            simulation_distance: 5,
            clouds: "false",
            particles: 2,
            entity_shadows: false,
            biome_blend: 0,
            mipmap_levels: 0,
            entity_distance: 0.5,
            cutout_leaves: false,
            weather_radius: 3,
            lod_distance: 0,
            opaque_ice: true,
            resolution_scale: 75,
            fxaa: false,
            dither_cutout_mips: false,
        },
        Preset::Performance => Table {
            render_distance: 8,
            simulation_distance: 6,
            clouds: "false",
            particles: 2,
            entity_shadows: false,
            biome_blend: 0,
            mipmap_levels: 0,
            entity_distance: 0.5,
            cutout_leaves: false,
            weather_radius: 3,
            lod_distance: 0,
            opaque_ice: false,
            resolution_scale: 100,
            fxaa: false,
            dither_cutout_mips: false,
        },
        Preset::Balanced => Table {
            render_distance: 12,
            simulation_distance: 8,
            clouds: "fast",
            particles: 1,
            entity_shadows: true,
            biome_blend: 1,
            mipmap_levels: 2,
            entity_distance: 0.75,
            cutout_leaves: true,
            weather_radius: 5,
            lod_distance: 0,
            opaque_ice: false,
            resolution_scale: 100,
            fxaa: false,
            dither_cutout_mips: false,
        },
        Preset::Quality => Table {
            render_distance: 16,
            simulation_distance: 12,
            clouds: "true",
            particles: 0,
            entity_shadows: true,
            biome_blend: 2,
            mipmap_levels: 4,
            entity_distance: 1.0,
            cutout_leaves: true,
            weather_radius: 10,
            lod_distance: 64,
            opaque_ice: false,
            resolution_scale: 100,
            fxaa: true,
            dither_cutout_mips: false,
        },
        Preset::Ultra => Table {
            render_distance: 24,
            simulation_distance: 12,
            clouds: "true",
            particles: 0,
            entity_shadows: true,
            biome_blend: 3,
            mipmap_levels: 4,
            entity_distance: 1.5,
            cutout_leaves: true,
            weather_radius: 10,
            lod_distance: 128,
            opaque_ice: false,
            resolution_scale: 100,
            fxaa: true,
            dither_cutout_mips: true,
        },
        Preset::Custom => return None,
    })
}

/// Sets what `preset`'s table names, in vanilla's options and Horizon's own.
pub fn apply_preset(preset: Preset, s: &mut Settings) {
    let Some(t) = table(preset) else { return };
    s.render_distance = t.render_distance;
    s.simulation_distance = t.simulation_distance;
    s.clouds = t.clouds.into();
    s.particles = t.particles;
    s.entity_shadows = t.entity_shadows;
    s.biome_blend = t.biome_blend;
    s.mipmap_levels = t.mipmap_levels;
    s.entity_distance = t.entity_distance;
    s.cutout_leaves = t.cutout_leaves;
    s.weather_radius = t.weather_radius;
    s.graphics_preset = "custom".into();
    let g = &mut s.horizon;
    g.preset = preset;
    g.lod_distance = t.lod_distance;
    g.cave_culling = true;
    g.gpu_culling = GpuCullingMode::Auto;
    g.entity_culling = EntityCullingMode::Asynchronous;
    g.particle_culling = ParticleCullingMode::Asynchronous;
    g.opaque_ice = t.opaque_ice;
    g.cache_shulker_boxes = true;
    g.cache_signs = true;
    g.cache_decorated_pots = true;
    g.cache_bells = true;
    g.cache_chests = true;
    g.cache_banners = true;
    g.cache_copper_golem_statues = true;
    g.chunk_updates = 0;
    g.upload_budget_kib = 0;
    g.sky = true;
    g.fog = true;
    g.weather = true;
    g.animated_textures = true;
    g.dither_cutout_mips = t.dither_cutout_mips;
    g.resolution_scale = t.resolution_scale;
    g.dynamic_resolution = false;
    g.fxaa = t.fxaa;
    g.taa = false;
    g.msaa4x = false;
    g.upscaling = Upscaling::Native;
}

/// Machine hardware tier used only on first launch (`options.txt` absent) to pick
/// a safe initial preset without overwriting an existing user configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HardwareTier {
    /// OpenGL 3.3 / software rasterizer / legacy Intel HD (2000–4000) / <= 4 GiB RAM.
    UltraLowLegacyGl,
    /// Integrated GPU or <= 8 GiB RAM.
    Low,
    /// Discrete GPU with <= 16 GiB RAM.
    Medium,
    /// Discrete GPU with > 16 GiB RAM (or unknown RAM).
    High,
}

fn is_legacy_intel_hd(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if !lower.contains("intel") {
        return false;
    }
    lower.contains("hd graphics 2000")
        || lower.contains("hd graphics 2500")
        || lower.contains("hd graphics 3000")
        || lower.contains("hd graphics 4000")
        || lower.contains("gma ")
        || lower.ends_with("hd graphics")
        || lower.contains("hd graphics (")
}

/// Classifies the active GPU adapter + system RAM into a first-launch tier.
pub fn detect_hardware_tier(info: &wgpu::AdapterInfo, ram_bytes: Option<u64>) -> HardwareTier {
    const GIB_4: u64 = 4 << 30;
    const GIB_8: u64 = 8 << 30;
    const GIB_16: u64 = 16 << 30;
    let low_ram_4 = ram_bytes.is_some_and(|b| b <= GIB_4);
    let low_ram_8 = ram_bytes.is_some_and(|b| b <= GIB_8);
    let mid_ram_16 = ram_bytes.is_some_and(|b| b <= GIB_16);

    if info.backend == wgpu::Backend::Gl
        || info.device_type == wgpu::DeviceType::Cpu
        || is_legacy_intel_hd(&info.name)
        || low_ram_4
    {
        return HardwareTier::UltraLowLegacyGl;
    }

    if info.device_type == wgpu::DeviceType::IntegratedGpu || low_ram_8 {
        return HardwareTier::Low;
    }

    if mid_ram_16 {
        HardwareTier::Medium
    } else {
        HardwareTier::High
    }
}

/// Applies first-launch defaults for `tier`. `Medium` and `High` keep the
/// existing `Settings::default()` untouched.
pub fn apply_first_launch_tier(tier: HardwareTier, s: &mut Settings) {
    match tier {
        HardwareTier::UltraLowLegacyGl => {
            apply_preset(Preset::FullPerformance, s);
            s.render_distance = 6;
            s.simulation_distance = 5;
        }
        HardwareTier::Low => {
            apply_preset(Preset::Performance, s);
        }
        HardwareTier::Medium | HardwareTier::High => {}
    }
}

#[cfg(test)]
mod tier_tests {
    use super::*;

    fn adapter(
        name: &str,
        device_type: wgpu::DeviceType,
        backend: wgpu::Backend,
    ) -> wgpu::AdapterInfo {
        wgpu::AdapterInfo {
            name: name.to_owned(),
            vendor: 0,
            device: 0,
            device_type,
            device_pci_bus_id: String::new(),
            driver: String::new(),
            driver_info: String::new(),
            backend,
            subgroup_min_size: 0,
            subgroup_max_size: 0,
            transient_saves_memory: Some(false),
            limit_bucket: None,
        }
    }

    #[test]
    fn ultra_low_legacy_gl_sets_rd6_sim5() {
        let gl = adapter(
            "Mesa Intel(R) HD Graphics 4000",
            wgpu::DeviceType::IntegratedGpu,
            wgpu::Backend::Gl,
        );
        let tier = detect_hardware_tier(&gl, Some(8 << 30));
        assert_eq!(tier, HardwareTier::UltraLowLegacyGl);

        let mut s = Settings::default();
        apply_first_launch_tier(tier, &mut s);
        assert_eq!(s.render_distance, 6);
        assert_eq!(s.simulation_distance, 5);
        assert_eq!(s.horizon.resolution_scale, 75);
    }

    #[test]
    fn igpu_sets_low_rd8_sim6_and_discrete_keeps_default() {
        let igpu = adapter(
            "Intel(R) UHD Graphics 620",
            wgpu::DeviceType::IntegratedGpu,
            wgpu::Backend::Dx12,
        );
        let low = detect_hardware_tier(&igpu, Some(16 << 30));
        assert_eq!(low, HardwareTier::Low);

        let mut s_low = Settings::default();
        apply_first_launch_tier(low, &mut s_low);
        assert_eq!(s_low.render_distance, 8);
        assert_eq!(s_low.simulation_distance, 6);

        let dgpu = adapter(
            "NVIDIA GeForce RTX 4070",
            wgpu::DeviceType::DiscreteGpu,
            wgpu::Backend::Vulkan,
        );
        let high = detect_hardware_tier(&dgpu, Some(32 << 30));
        assert_eq!(high, HardwareTier::High);

        let mut s_high = Settings::default();
        apply_first_launch_tier(high, &mut s_high);
        assert_eq!(s_high.render_distance, 12);
    }
}

//! Plan frame targets and helper pipelines from the passes the device accepted. Terrain
//! fallbacks must be settled before surveying samplers, clears and mipmap reads.

use std::collections::HashMap;

use horizon_shaders::{BUFFERS, BufferSize, Group};

use super::{
    ColorLayout, DownPipelines, Entities, Pass, Pipeline, ShadowLayout, Sky, Source,
    attachment_bytes, down_pipelines, entry, helper, holds_floats, mod_bindings,
    prune_dead_mipmaps, shadow_copies, shadow_images, target, texture_entry,
};
use crate::gfx::pack_hand::PackHand;
use crate::gfx::pack_shadow::ShadowTargets;

/// Geometry passes in the two cameras, independent of the full-screen chains.
pub(super) struct WorldPasses {
    pub terrain: Option<Pass>,
    pub terrain_cutout: Option<Pass>,
    pub water: Option<Pass>,
    pub shadow_terrain: Option<Pass>,
    pub shadow_terrain_cutout: Option<Pass>,
    pub shadow_water: Option<Pass>,
    pub sky: Option<Sky>,
    pub entities: Option<Entities>,
    pub clouds: Option<Pass>,
    pub lines: Option<Pass>,
    pub weather: Option<[Pass; 2]>,
    pub hand: Option<(Pass, PackHand)>,
    pub hand_water: Option<Pass>,
    pub mod_passes: Vec<mod_bindings::ModPass>,
}

pub(super) struct TerrainSplit {
    pub camera: bool,
    pub shadow: bool,
}

pub(super) struct DepthCopies {
    pub depth1: bool,
    pub depth2: bool,
    pub water_mask: bool,
    pub aux_depth_sampled: Vec<bool>,
}

type Helper = (wgpu::RenderPipeline, wgpu::BindGroupLayout);

pub(super) struct Blit {
    pub blit: Option<Helper>,
    pub blit_depth: bool,
    pub cleared: Vec<usize>,
    pub other_clears: Vec<usize>,
    pub export_depth: Option<Helper>,
}

pub(super) struct Mipmaps {
    pub mipped: u16,
    pub unwritten_flips: u16,
    pub down: HashMap<wgpu::TextureFormat, DownPipelines>,
}

impl WorldPasses {
    pub fn finish(&mut self, split: TerrainSplit, notes: &mut Vec<String>) {
        // Terrain in two parts draws both or neither: one alone would leave the other part's
        // terrain undrawn. Without either, the game draws all terrain, as when the terrain
        // program of a pack that doesn't split can't draw.
        if split.camera
            && self.terrain.is_some() != self.terrain_cutout.is_some()
            && let Some(p) = self.terrain.take().or(self.terrain_cutout.take())
        {
            notes.push(format!(
                "{}: the other part of terrain can't draw; the game draws all terrain",
                p.name
            ));
        }
        match (&self.terrain, &self.terrain_cutout) {
            (Some(t), None) => notes.push(format!("terrain draws with {}", t.name)),
            (t, Some(c)) => {
                if let Some(t) = t {
                    notes.push(format!("solid terrain draws with {}", t.name));
                }
                notes.push(format!("cutout terrain draws with {}", c.name));
            }
            (None, None) => {}
        }
        if split.shadow
            && self.shadow_terrain.is_some() != self.shadow_terrain_cutout.is_some()
            && let Some(p) = self
                .shadow_terrain
                .take()
                .or(self.shadow_terrain_cutout.take())
        {
            notes.push(format!(
                "{}: the other part of shadow terrain can't draw; the shadow map stays clear",
                p.name
            ));
        }
        match (&self.shadow_terrain, &self.shadow_terrain_cutout) {
            (Some(t), None) => notes.push(format!("terrain casts shadows with {}", t.name)),
            (t, Some(c)) => {
                if let Some(t) = t {
                    notes.push(format!("solid terrain casts shadows with {}", t.name));
                }
                notes.push(format!("cutout terrain casts shadows with {}", c.name));
            }
            (None, None) => {}
        }
        if let Some(p) = &self.shadow_water {
            notes.push(format!("translucent terrain casts shadows with {}", p.name));
        }
        if let Some(w) = &self.water {
            notes.push(format!("translucent terrain draws with {}", w.name));
        }
        // Timed (and labelled) apart from the solid shadow pass that runs the same program.
        if let Some(p) = &mut self.shadow_water {
            p.name.push_str(" (translucent)");
        }
        for (part, pass) in self
            .sky
            .iter()
            .flat_map(|s| [("sky", &s.basic), ("sun and moon", &s.textured)])
        {
            if let Some(p) = pass {
                notes.push(format!("the {part} draw with {}", p.name));
            }
        }
        let parts = [
            "entities",
            "block entities",
            "translucent entities",
            "particles",
        ];
        if let Some(l) = &self.lines {
            notes.push(format!("the block outline draws with {}", l.name));
        }
        if let Some(c) = &self.clouds {
            notes.push(format!("clouds draw with {}", c.name));
        }
        if let Some((h, _)) = &self.hand {
            notes.push(format!("the hand draws with {}", h.name));
        }
        if let Some(h) = &self.hand_water {
            notes.push(format!("translucent held items draw with {}", h.name));
        }
        if let Some([w, _]) = &self.weather {
            notes.push(format!("rain and snow draw with {}", w.name));
        }
        for (part, pass) in self
            .entities
            .iter()
            .flat_map(|e| parts.iter().zip(&e.passes))
        {
            if let Some(p) = pass {
                notes.push(format!("{part} draw with {}", p.name));
            }
        }
        // Timed (and labelled) apart from the terrain's shadow pass, which may run the same
        // program.
        for e in self.entities.iter_mut() {
            let only = [
                (e.only.0, " (only the player)"),
                (e.only.1, " (only those that emit light)"),
            ];
            for ((part, pass), (only, which)) in parts.iter().zip(&mut e.shadow).zip(only) {
                if let Some(p) = pass {
                    let which = if only { which } else { "" };
                    notes.push(format!("{part}{which} cast shadows with {}", p.name));
                    p.name.push_str(&format!(" ({part})"));
                }
            }
        }
    }

    pub fn depth_copies(
        &self,
        passes: &[Pass],
        shadow_comp: &[Pass],
        aux_depths: usize,
    ) -> DepthCopies {
        let reads_depth = |source| {
            passes
                .iter()
                .filter(|p| matches!(p.group, Group::Deferred | Group::Composite | Group::Final))
                .chain(&self.water)
                .chain(self.weather.iter().take(1).flatten())
                .chain(self.mod_passes.iter().map(|m| &m.pass))
                .flat_map(|p| std::iter::once(p).chain(&p.compute))
                .any(|p| p.samplers.iter().any(|s| s.source == source))
        };
        let reads_depth2 = reads_depth(Source::Depth2);
        // A stage-2 fallback can write depth even without a water or hand program.
        let depth1 = reads_depth(Source::Depth1) || (self.hand.is_none() && reads_depth2);
        let depth2 = self.hand.is_some() && reads_depth2;
        let water_mask = (self.water.iter())
            .flat_map(|p| &p.samplers)
            .any(|s| s.source == Source::WaterMask);
        let aux_depth_sampled: Vec<bool> = (0..aux_depths)
            .map(|idx| {
                self.mod_passes.iter().any(|m| m.aux_depth == Some(idx))
                    || self
                        .every_pass(passes, shadow_comp)
                        .flat_map(|p| std::iter::once(p).chain(&p.compute))
                        .any(|p| p.samplers.iter().any(|s| s.source == Source::ModDepth(idx)))
            })
            .collect();
        DepthCopies {
            depth1,
            depth2,
            water_mask,
            aux_depth_sampled,
        }
    }

    fn every_pass<'a>(
        &'a self,
        passes: &'a [Pass],
        shadow_comp: &'a [Pass],
    ) -> impl Iterator<Item = &'a Pass> {
        (passes
            .iter()
            .chain(shadow_comp)
            .chain(&self.terrain)
            .chain(&self.terrain_cutout)
            .chain(&self.water))
        .chain(
            self.shadow_terrain
                .iter()
                .chain(&self.shadow_terrain_cutout)
                .chain(&self.shadow_water),
        )
        .chain(
            self.sky
                .iter()
                .flat_map(|s| s.basic.iter().chain(&s.textured)),
        )
        .chain(self.entities.iter().flat_map(|e| e.passes.iter().flatten()))
        .chain(self.entities.iter().flat_map(|e| e.shadow.iter().flatten()))
        .chain(&self.clouds)
        .chain(&self.lines)
        .chain(self.weather.iter().flatten())
        .chain(self.hand.iter().map(|h| &h.0))
        .chain(&self.hand_water)
        .chain(self.mod_passes.iter().map(|m| &m.pass))
    }

    pub fn shadow_targets(
        &self,
        device: &wgpu::Device,
        shadow: &ShadowLayout,
        shadow_doubled: u16,
        passes: &[Pass],
        shadow_comp: &[Pass],
        notes: &mut Vec<String>,
    ) -> Option<ShadowTargets> {
        let shadow_config = &shadow.config;
        let every_pass = || self.every_pass(passes, shadow_comp);
        shadow.formats.map(|f| {
            let shadow_passes = || every_pass().flat_map(|p| std::iter::once(p).chain(&p.compute));
            let colors = shadow_passes().fold(0u16, |m, p| {
                let own = if p.group.shadow() {
                    p.reads | p.written | p.flip
                } else {
                    0
                };
                m | own | p.shadow_reads | shadow_images(&p.images)
            }) & shadow.colors;
            let storage = shadow_passes().fold(0, |mask, p| mask | shadow_images(&p.images));
            // Any shadowcolor sampled by a pre-`clear_rest` shadow geometry pass before an
            // always-opened terrain shadow pass writes (and clears) it must clear in
            // `begin_frame`, so the sampler reads the clear colour instead of last frame's data.
            let mut shadow_written = 0u16;
            let mut shadow_pre_read = 0u16;
            for p in [&self.shadow_terrain, &self.shadow_terrain_cutout].into_iter().flatten() {
                shadow_pre_read |= (p.reads | p.shadow_reads) & !shadow_written;
                shadow_written |= p.written;
            }
            for p in self.entities.iter().flat_map(|e| e.shadow.iter().flatten()) {
                shadow_pre_read |= (p.reads | p.shadow_reads) & !shadow_written;
            }
            let copied = shadow_passes().fold(0, |mask, p| mask | shadow_copies(p));
            let image_sink = shadow_passes().any(|p| p.group.shadow() && p.sink);
            let depth1 = every_pass()
                .flat_map(|p| &p.samplers)
                .any(|s| matches!(s.source, Source::ShadowDepth(1, _)));
            let t = ShadowTargets::new(
                device,
                shadow_config,
                f,
                colors,
                shadow_doubled & colors,
                depth1,
                storage,
                storage | shadow_pre_read,
                copied,
                image_sink,
            );
            notes.push(format!(
                "shadow map {0}x{0} over {2} blocks, sunPathRotation {3}, shadowcolor buffers {colors:#b} (two textures: {4:#b}){1}",
                t.size,
                if depth1 { ", shadowtex1" } else { "" },
                shadow_config.distance,
                shadow_config.sun_path_rotation,
                shadow_doubled & colors,
            ));
            t
        })
    }

    pub fn blit(
        &self,
        device: &wgpu::Device,
        colors: &ColorLayout,
        sizes: &[Option<BufferSize>; BUFFERS],
        passes: &[Pass],
    ) -> Blit {
        let formats = &colors.formats;
        // Any program can leave pixels untouched. Composite-style passes also write the
        // alternate image, so their first write does not replace the main image's clear.
        let mut cleared = Vec::new();
        for b in 1..BUFFERS {
            let bit = 1u16 << b;
            let touched = |p: &&Pass| (p.reads | p.flip | p.written) & bit != 0;
            // Gbuffers passes cover part of their targets: a clear is needed if they touch it.
            let first = self
                .sky
                .iter()
                .flat_map(|s| s.basic.iter().chain(&s.textured))
                .chain(&self.terrain)
                .chain(&self.terrain_cutout)
                .chain(self.entities.iter().flat_map(|e| e.passes.iter().flatten()))
                .chain(&self.clouds)
                .chain(&self.lines)
                .chain(&self.water)
                .chain(self.weather.iter().take(1).flatten())
                .chain(self.hand.iter().map(|h| &h.0))
                .chain(&self.hand_water)
                .chain(
                    self.mod_passes
                        .iter()
                        .filter(|m| m.slot != horizon_shaders::ModPassSlot::Shadow)
                        .map(|m| &m.pass),
                )
                .find(touched)
                .map(|_| true)
                .or_else(|| passes.iter().find(touched).map(|_| true));
            if colors.clears[b].is_some() && first == Some(true) {
                cleared.push(b);
            }
        }
        // Terrain tests against the world's depth (entities...), so the blit copies it then.
        let blit_depth = !self.mod_passes.is_empty()
            || self.terrain.is_some()
            || self.terrain_cutout.is_some()
            || self.water.is_some()
            || self.sky.is_some()
            || self.entities.as_ref().is_some_and(Entities::drawn)
            || self.clouds.is_some()
            || self.lines.is_some()
            || self.weather.is_some()
            || self.hand.is_some()
            || passes
                .iter()
                .flat_map(|p| std::iter::once(p).chain(&p.compute))
                .any(|p| {
                    p.samplers.iter().any(|s| {
                        matches!(s.source, Source::Depth | Source::Depth1 | Source::Depth2)
                    })
                });
        // Buffers of a size of their own clear apart from the blit, which writes colortex0.
        let (mut cleared, mut other_clears): (Vec<usize>, Vec<usize>) =
            cleared.into_iter().partition(|&b| sizes[b].is_none());
        let limits = device.limits();
        let max_attachments = (limits.max_color_attachments as usize).min(8);
        let mut bytes = attachment_bytes(0, formats[0]);
        let mut attachments = 1;
        cleared.retain(|&b| {
            let next = attachment_bytes(bytes, formats[b]);
            if attachments < max_attachments && next <= limits.max_color_attachment_bytes_per_sample
            {
                attachments += 1;
                bytes = next;
                true
            } else {
                other_clears.push(b);
                false
            }
        });
        let float = wgpu::TextureSampleType::Float { filterable: true };
        // The world's colour is floats: an integer colortex0 (`RGBA32UI`...) gets only what the
        // pack writes, and is cleared in a pass of its own.
        let world_color = holds_floats(formats[0]);
        if !world_color {
            other_clears.push(0);
        }
        let mut world_target = world_color.then(|| target(formats[0])).flatten();
        if colors.rgb & 1 != 0
            && let Some(t) = &mut world_target
        {
            t.write_mask = wgpu::ColorWrites::COLOR;
        }
        let blit_targets = std::iter::once(world_target);
        // Cleared by the pass's load operation; the shader writes nothing there.
        let blit_targets: Vec<_> = blit_targets
            .chain(cleared.iter().map(|&b| {
                Some(wgpu::ColorTargetState {
                    format: formats[b],
                    blend: None,
                    write_mask: wgpu::ColorWrites::empty(),
                })
            }))
            .collect();
        let blit = (world_color || blit_depth || !cleared.is_empty()).then(|| {
            helper(
                device,
                "vs_full",
                if blit_depth {
                    "fs_blit"
                } else {
                    "fs_blit_color"
                },
                &[
                    texture_entry(0, float),
                    texture_entry(1, wgpu::TextureSampleType::Float { filterable: false }),
                ],
                &blit_targets,
                // GL's window depth, written for depthtex0 and the terrain's depth test.
                blit_depth.then_some(wgpu::DepthStencilState {
                    format: wgpu::TextureFormat::Depth32Float,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::Always),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
            )
        });
        let export_depth = blit_depth.then(|| {
            helper(
                device,
                "vs_full",
                "fs_export_depth",
                &[texture_entry(
                    1,
                    wgpu::TextureSampleType::Float { filterable: false },
                )],
                &[],
                Some(wgpu::DepthStencilState {
                    format: wgpu::TextureFormat::Depth32Float,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::Always),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
            )
        });
        Blit {
            blit,
            blit_depth,
            cleared,
            other_clears,
            export_depth,
        }
    }

    pub fn mipmaps(
        &self,
        device: &wgpu::Device,
        formats: &[wgpu::TextureFormat; BUFFERS],
        passes: &mut [Pass],
        sizes: &[Option<BufferSize>; BUFFERS],
        pre_flips: u16,
        notes: &mut Vec<String>,
    ) -> Mipmaps {
        let filterable = |b: usize| {
            formats[b].sample_type(None, Some(device.features()))
                == Some(wgpu::TextureSampleType::Float { filterable: true })
        };
        let asked_all = passes.iter().fold(0u16, |m, p| m | p.mipmaps);
        let filterable_asked = (0..BUFFERS)
            .filter(|&b| asked_all & 1 << b != 0 && filterable(b))
            .fold(0u16, |m, b| m | 1 << b);
        if asked_all & !filterable_asked != 0 {
            notes.push(format!(
                "mipmaps of unfilterable buffers are not generated (buffers {:#b})",
                asked_all & !filterable_asked
            ));
        }
        let opaque_mip_reads = self
            .sky
            .iter()
            .flat_map(|s| s.basic.iter().chain(&s.textured))
            .chain(&self.terrain)
            .chain(&self.terrain_cutout)
            .chain(self.entities.iter().flat_map(|e| {
                e.passes
                    .iter()
                    .zip(e.late)
                    .filter(|&(_, late)| !late)
                    .filter_map(|(p, _)| p.as_ref())
            }))
            .chain(&self.clouds)
            .chain(&self.lines)
            .chain(self.hand.iter().map(|h| &h.0))
            .chain(
                self.mod_passes
                    .iter()
                    .filter(|m| {
                        matches!(
                            m.slot,
                            horizon_shaders::ModPassSlot::AfterSky
                                | horizon_shaders::ModPassSlot::AfterOpaqueGbuffers
                        )
                    })
                    .map(|m| &m.pass),
            )
            .flat_map(|p| std::iter::once(p).chain(&p.compute))
            .fold(0u16, |m, p| m | p.mip_reads);
        let translucent_mip_reads = self
            .water
            .iter()
            .chain(self.weather.iter().take(1).flatten())
            .chain(self.entities.iter().flat_map(|e| {
                e.passes
                    .iter()
                    .zip(e.late)
                    .filter(|&(_, late)| late)
                    .filter_map(|(p, _)| p.as_ref())
            }))
            .chain(&self.hand_water)
            .chain(
                self.mod_passes
                    .iter()
                    .filter(|m| {
                        matches!(
                            m.slot,
                            horizon_shaders::ModPassSlot::AfterTranslucentGbuffers
                                | horizon_shaders::ModPassSlot::AfterWeather
                        )
                    })
                    .map(|m| &m.pass),
            )
            .flat_map(|p| std::iter::once(p).chain(&p.compute))
            .fold(0u16, |m, p| m | p.mip_reads);
        let unwritten_flips =
            pre_flips | passes.iter().fold(0u16, |m, p| m | (p.flip & !p.written));
        prune_dead_mipmaps(
            passes,
            opaque_mip_reads,
            translucent_mip_reads,
            unwritten_flips,
            sizes,
        );
        let asked = passes.iter().fold(0u16, |m, p| m | p.mipmaps);
        let mipped = (0..BUFFERS)
            .filter(|&b| asked & 1 << b != 0 && filterable(b))
            .fold(0u16, |m, b| m | 1 << b);
        let mut down = HashMap::new();
        if mipped != 0 {
            let down_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("Shader pack helpers"),
                source: wgpu::ShaderSource::Wgsl(include_str!("../pack_post.wgsl").into()),
            });
            for b in (0..BUFFERS).filter(|b| mipped & 1 << b != 0) {
                down.entry(formats[b])
                    .or_insert_with(|| down_pipelines(device, &down_module, formats[b]));
            }
        }
        Mipmaps {
            mipped,
            unwritten_flips,
            down,
        }
    }

    pub fn shadow_cache_eligible(&self, shadow_comp: &[Pass]) -> bool {
        // Earlier passes may change indirect arguments without changing the light/camera
        // cache key. Keep those shadowcomp dispatches live; direct-only packs retain caching.
        !self
            .mod_passes
            .iter()
            .any(|m| m.slot == horizon_shaders::ModPassSlot::Shadow)
            && !shadow_comp.iter().any(|pass| {
                std::iter::once(pass).chain(&pass.compute).any(|p| {
                    matches!(
                        p.pipeline,
                        Pipeline::Compute {
                            indirect: Some(_),
                            ..
                        }
                    )
                })
            })
    }
}

/// `vs_uv` copies colortex0, `vs_screen` scales an already oriented final target.
pub(super) fn screen_copy(
    device: &wgpu::Device,
    vertex: &str,
    screen: wgpu::TextureFormat,
) -> Helper {
    let float = wgpu::TextureSampleType::Float { filterable: true };
    helper(
        device,
        vertex,
        "fs_copy",
        &[
            texture_entry(0, float),
            entry(
                2,
                wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            ),
        ],
        &[target(screen)],
        None,
    )
}

/// Enlarges a final target smaller than the window (`fs_enlarge`).
pub(super) fn screen_enlarge(device: &wgpu::Device, screen: wgpu::TextureFormat) -> Helper {
    let float = wgpu::TextureSampleType::Float { filterable: true };
    helper(
        device,
        "vs_screen",
        "fs_enlarge",
        &[
            texture_entry(0, float),
            entry(
                2,
                wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            ),
            entry(
                3,
                wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
            ),
        ],
        &[target(screen)],
        None,
    )
}

pub(super) fn shared_label(solid: Option<&Pass>, cutout: Option<&Pass>) -> Option<String> {
    match (solid, cutout) {
        (Some(solid), Some(cutout)) => Some(if solid.name == cutout.name {
            solid.name.clone()
        } else {
            format!("{}+{}", solid.name, cutout.name)
        }),
        _ => None,
    }
}

pub(super) fn preserve_rgb_alpha(passes: &mut [Pass], colors: &ColorLayout, storage: u16) {
    // Three-channel RGB buffers keep alpha = 1 via `ColorWrites::COLOR`, so a full-screen
    // overwrite clears them with `Color::BLACK` (alpha = 1) instead of loading DRAM tiles,
    // unless a storage image (`colorimgN`) can write arbitrary alpha into an RGBA-backed texture.
    let rgb_storage = colors.rgb & storage;
    if rgb_storage != 0 {
        for pass in passes {
            for &(location, buffer) in &pass.writes {
                if location < 32
                    && rgb_storage & 1 << buffer != 0
                    && colors.formats[buffer] != wgpu::TextureFormat::Rg11b10Ufloat
                {
                    pass.overwrite_locations &= !(1u32 << location);
                }
            }
        }
    }
}

//! Settle the terrain path, including layout, multi-draw and GPU culling.

use super::*;

impl Setup<'_> {
    pub(in crate::gfx) fn select_terrain(
        &self,
        terrain: &TerrainProgram<'_>,
        candidates: TerrainCandidates,
        indirect_execution: bool,
        pack_starts_wide: bool,
        has_timer: bool,
    ) -> TerrainBackend {
        let TerrainCandidates {
            flat,
            cull,
            buffered,
            translucent,
            translucent_flipped,
        } = candidates;
        let Setup {
            device,
            adapter,
            info,
            kept,
            parallel,
            frame,
            ..
        } = *self;
        let alpha_blend = wgpu::BlendState::ALPHA_BLENDING;
        // With flat draws' page groups the per-section solid draws read their vertices from
        // the same page via `page_group`, in either layout of the solid quads
        // (`mesher::packed`): only the origins stay a vertex buffer, at slot 1.
        // Quad culling's passes are made with the renderer, not by the first frame that culls:
        // compiling them then would be a hitch.
        let quad_hiz = cull.as_ref().and_then(cull::Cull::hiz_read_layout).zip(
            quad_cull::wanted(info, device)
                // Measured needs the GPU's times; without them nothing changes.
                .filter(|policy| policy.mode == quad_cull::Mode::Always || has_timer),
        );
        let (solid, solid_opaque, solid_cutout, solid_mirror, flipped, quad_cull) = match &flat {
            Some(f) => {
                let pulled_layout = kept.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("Horizon terrain layout (pulled)"),
                    bind_group_layouts: &[Some(&terrain.bindings), Some(&f.draw_layout)],
                    ..Default::default()
                });
                let origins = [None, terrain.terrain_buffers[1].clone()];
                let section = |label: &str, vertex: &str, fragment: &str, cull| {
                    terrain.solid_in(&pulled_layout, label, vertex, fragment, &origins, cull)
                };
                let (back, front) = (wgpu::Face::Back, wgpu::Face::Front);
                together! { parallel;
                    let solid = section("Terrain solid", "vs_section", "fs_solid", back);
                    let solid_opaque = section(
                        "Terrain solid opaque",
                        "vs_section_opaque",
                        "fs_opaque",
                        back,
                    );
                    let solid_cutout = section(
                        "Terrain solid cutout",
                        "vs_section_cutout",
                        "fs_solid",
                        back,
                    );
                    let solid_mirror = terrain.pipeline_in(
                        &pulled_layout,
                        "Terrain solid (mirrored)",
                        "vs_section",
                        "fs_solid_mirror",
                        &origins,
                        wgpu::PrimitiveTopology::TriangleList,
                        Some(front),
                        true,
                        true,
                        None,
                    );
                    let flipped =
                        section("Terrain solid (flipped)", "vs_section", "fs_solid", front);
                    let quad_cull = quad_hiz.and_then(|(hiz, policy)| {
                        quad_cull::QuadCull::new(device, &terrain_shader(), hiz, policy)
                    });
                }
                (
                    solid,
                    solid_opaque,
                    solid_cutout,
                    solid_mirror,
                    flipped,
                    quad_cull,
                )
            }
            None => {
                let (solid, solid_opaque, solid_cutout, solid_mirror, flipped) =
                    buffered.unwrap_or_else(|| terrain.buffered_solids());
                (
                    solid,
                    solid_opaque,
                    solid_cutout,
                    solid_mirror,
                    flipped,
                    None,
                )
            }
        };
        // The solid quads in the compact layout where every pass reads it; the first world
        // frames settle it for the picked pack (`follow_packed_layout`).
        let packed_on = packed_wanted(
            info.backend,
            cfg!(windows),
            std::env::var("HORIZON_PACKED_QUADS").ok().as_deref(),
        );
        let packed_quads = flat.is_some() && !pack_starts_wide && packed_on;
        packed::pack_quads(packed_quads);
        // The visibility buffer's ids name 24-byte records.
        let narrow_quads = packed_quads && !visbuffer::wanted(device);
        narrow::narrow_quads(narrow_quads);
        let far_narrow_quads = narrow_quads;
        crate::lod::packed::far_narrow_quads(far_narrow_quads);
        let visbuf = flat
            .as_ref()
            .filter(|_| visbuffer::wanted(device))
            .map(|f| {
                log::info!(
                    "Horizon: solid terrain through a visibility buffer (HORIZON_VISBUFFER)"
                );
                visbuffer::Visbuffer::new(
                    device,
                    &terrain.bindings,
                    f,
                    (frame.format, frame.linear_light),
                    &terrain.sprite_constants,
                )
            });
        let multi_draw = device
            .features()
            .contains(wgpu::Features::INDIRECT_FIRST_INSTANCE)
            && indirect_execution;
        let multi_draw_limit = native_multi_draw_limit(adapter, multi_draw);
        // Where flat page groups exist, translucent draws read their vertices or records
        // from the arena page, as the solid ones do (`vs_section`; also #18478, a GL driver
        // that read their vertex buffers wrong).
        let (translucent, translucent_flipped) = match &flat {
            Some(f) => {
                let layout = kept.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("Horizon terrain layout (pulled)"),
                    bind_group_layouts: &[Some(&terrain.bindings), Some(&f.draw_layout)],
                    ..Default::default()
                });
                let pulled = |label, cull| {
                    terrain.pipeline_in(
                        &layout,
                        label,
                        "vs_section",
                        "fs_translucent",
                        &[None, terrain.terrain_buffers[1].clone()],
                        wgpu::PrimitiveTopology::TriangleList,
                        Some(cull),
                        true,
                        true,
                        Some(alpha_blend),
                    )
                };
                (
                    pulled("Terrain translucent (pulled)", wgpu::Face::Back),
                    pulled("Terrain translucent flipped (pulled)", wgpu::Face::Front),
                )
            }
            None => (translucent, translucent_flipped),
        };
        TerrainBackend {
            solid,
            solid_opaque,
            solid_cutout,
            solid_mirror,
            quad_cull,
            translucent,
            flat,
            cull,
            visbuf,
            packed_on,
            packed_quads,
            narrow_quads,
            far_narrow_quads,
            multi_draw,
            multi_draw_limit,
            flipped,
            translucent_flipped,
        }
    }
}

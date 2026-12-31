use super::*;

// The SDK makes World and PackPost public. Their public interfaces mention Geometry and
// TerrainList. Keep access scoped to gfx through the re-exports in pack_post.

/// Which of the frame's terrain draws: the camera's solid or translucent ones, or the shadow
/// camera's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerrainList {
    /// All of the camera's solid draws, for a pack that draws solid terrain in one pass.
    Solid,
    /// The camera's solid draws that hold quads over opaque texels (`mesher::Part::Opaque`),
    /// for a pack that draws solid and cutout terrain with programs of their own
    /// (`PackPost::split_terrain`); quads of the other part among them are left out by the
    /// program (`pack_atlas::game_terrain`).
    SolidOpaque,
    /// The camera's solid draws that hold cutout quads (`mesher::Part::Cutout`), for the same.
    SolidCutout,
    Translucent,
    /// All of the shadow camera's solid draws, for a pack drawing shadow terrain in one pass.
    ShadowSolid,
    /// The shadow camera's opaque solid draws (`PackPost::split_shadow_terrain`).
    ShadowSolidOpaque,
    /// The shadow camera's cutout solid draws (`PackPost::split_shadow_terrain`).
    ShadowSolidCutout,
    ShadowTranslucent,
}

impl TerrainList {
    pub(super) fn translucent(self) -> bool {
        matches!(self, Self::Translucent | Self::ShadowTranslucent)
    }

    /// Whether the list draws the camera's solid terrain, whole or one of its parts.
    #[cfg(test)]
    pub(in crate::gfx) fn solid(self) -> bool {
        matches!(self, Self::Solid | Self::SolidOpaque | Self::SolidCutout)
    }

    /// Whether the list draws the shadow camera's solid terrain, whole or one of its parts.
    #[cfg(test)]
    pub(in crate::gfx) fn shadow_solid(self) -> bool {
        matches!(
            self,
            Self::ShadowSolid | Self::ShadowSolidOpaque | Self::ShadowSolidCutout
        )
    }
}

/// Whether `solid` and `cutout` can draw inside one render pass, keeping colour and depth
/// attachments on-chip between them (critical on Apple's tiled GPUs).
pub(super) fn can_share_terrain_pass(solid: &Pass, cutout: &Pass) -> bool {
    let written_read = if solid.group.shadow() {
        (cutout.reads | cutout.shadow_reads) & solid.written != 0
    } else {
        cutout.reads & solid.written != 0
    };
    solid.group == cutout.group
        && solid.writes == cutout.writes
        && !solid.sink
        && !cutout.sink
        && solid.viewport == cutout.viewport
        && cutout.compute.is_empty()
        && cutout.snapshots == 0
        && cutout.mipmaps == 0
        && cutout.copies == 0
        && cutout.image_copies == 0
        && shadow_copies(cutout) == 0
        && !written_read
        && solid.images.is_empty()
        && cutout.images.is_empty()
        && !solid.buffers
        && !cutout.buffers
        && solid.depth_prepass_pipelines().is_some() == cutout.depth_prepass_pipelines().is_some()
}

impl GeometryIndicesCache {
    pub(in crate::gfx) fn get_or_create<'a>(
        &'a mut self,
        device: &wgpu::Device,
        buffer: &wgpu::Buffer,
        layout: &wgpu::BindGroupLayout,
    ) -> &'a wgpu::BindGroup {
        let matches = self
            .group
            .as_ref()
            .is_some_and(|((old_buffer, old_layout), _)| {
                old_buffer == buffer && old_layout == layout
            });
        if !matches {
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Shader pack geometry indices"),
                layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                }],
            });
            self.group = Some(((buffer.clone(), layout.clone()), group));
        }
        &self.group.as_ref().unwrap().1
    }
}

/// Draws the game's terrain of one list into a pass; calls its third argument with each arena
/// page before drawing from it.
/// Draws a list's terrain: indexed, or for a program with a geometry stage, without indices and
/// with that many instances (and its index buffer bound in set 5 by this layout).
pub(in crate::gfx) type TerrainDraw<'a> = dyn FnMut(
        &mut wgpu::RenderPass<'_>,
        TerrainList,
        &dyn Fn(&mut wgpu::RenderPass<'_>, u32),
        Option<(u32, &wgpu::BindGroupLayout)>,
        &mut GeometryIndicesCache,
    ) + 'a;

/// Header (sprite-rect words, state count), sprite rectangles, then model/fluid ids.
/// Keeping immutable tables together leaves the existing three storage bindings intact.
pub(in crate::gfx) fn terrain_tables(table: &[i32], rects: &[u32]) -> Vec<i32> {
    let rects = if rects.is_empty() { &[0, 0][..] } else { rects };
    [rects.len() as i32, (table.len() / 2) as i32]
        .into_iter()
        .chain(rects.iter().map(|&v| v as i32))
        .chain(table.iter().copied())
        .collect()
}

pub(in crate::gfx) fn block_ids(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    table: &[i32],
    rects: &[u32],
) -> Option<(wgpu::BindGroupLayout, wgpu::Buffer, wgpu::Buffer)> {
    let buffer = |label, contents: &[u8]| {
        if contents.len() as u64 > device.limits().max_storage_buffer_binding_size {
            return None;
        }
        let buffer = crate::gfx::arena::try_create(
            device,
            label,
            contents.len() as u64,
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        )?;
        queue.write_buffer(&buffer, 0, contents);
        Some(buffer)
    };
    let ids = buffer("Unknown terrain sources", &[0; 8])?;
    let rects = buffer(
        "Shader pack terrain tables",
        bytemuck::cast_slice(&terrain_tables(table, rects)),
    )?;
    let storage = |binding| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::VERTEX,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only: true },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    };
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Shader pack terrain"),
        entries: &[storage(0), storage(1), storage(2)],
    });
    Some((layout, ids, rects))
}

/// The game's geometry a gbuffers program draws: its vertex buffers and, for flat draws
/// (flat.rs), the layout of their bind group 1.
#[derive(Clone)]
pub struct Geometry<'a> {
    pub buffers: &'a [Option<wgpu::VertexBufferLayout<'a>>],
    pub table: Option<&'a wgpu::BindGroupLayout>,
    /// Writes depth (the sky does not).
    pub depth_write: bool,
    /// What `texture` reads instead of the block atlas.
    pub atlas: Option<wgpu::TextureView>,
    /// This draw uses the block atlas's surface identities.
    pub material_maps: bool,
    /// `mc_Entity`'s table at set 3 (flat terrain).
    pub ids: Option<&'a wgpu::BindGroupLayout>,
    /// Back faces are culled, as for the game's own terrain.
    pub cull: bool,
}

impl<'a> Geometry<'a> {
    pub(super) fn entity(
        buffers: &'a [Option<wgpu::VertexBufferLayout<'a>>],
        layout: &'a wgpu::BindGroupLayout,
        world: &World<'_>,
    ) -> Self {
        Self {
            buffers,
            table: Some(layout),
            depth_write: true,
            atlas: world.celestial.clone(),
            material_maps: false,
            ids: None,
            cull: false,
        }
    }
}

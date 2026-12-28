//! The two GPU passes for a shader-pack oversized GUI item. The offscreen texture is
//! RGBA8 (not sRGB or HDR) so the second shader can read the original bytes.
use std::{collections::HashMap, sync::Arc};

use super::{Blend, HudBatch, HudVertex, ItemMaterial, pack_text::PackText};
use crate::gfx::{core_models::Gui, frame_targets, upload::Uploads};

/// One untriangulated item-model face: corners, UVs, normal, colour and material. These retain
/// Java's corner order for gl_VertexID.
pub type ItemPictureFace = ([[f32; 3]; 4], [[f32; 2]; 4], [f32; 3], u32, ItemMaterial);

pub(super) struct ItemPicture {
    size: [f32; 2],
    vertices: Vec<HudVertex>,
    /// The vertices each material draws.
    runs: Vec<(std::ops::Range<u32>, ItemMaterial)>,
}

impl HudBatch {
    /// `OversizedItemRenderer.prepare` followed by its `GUI_TEXTURED_PREMULTIPLIED_ALPHA`
    /// blit. The existing screen draw stays available if the GPU can't prepare the picture.
    pub fn item_picture(
        &mut self,
        [x, y, w, h]: [f32; 4],
        clip: Option<[f32; 4]>,
        faces: impl Iterator<Item = ItemPictureFace>,
        native: impl FnOnce(&mut Self),
    ) {
        let mut vertices = Vec::new();
        let mut runs: Vec<(std::ops::Range<u32>, ItemMaterial)> = Vec::new();
        for (points, uv, normal, color, material) in faces {
            let normal = super::item_normal(normal);
            let first = vertices.len() as u32;
            match runs.last_mut() {
                Some((run, last)) if *last == material => run.end = first + 6,
                _ => runs.push((first..first + 6, material)),
            }
            for i in [0, 1, 2, 0, 2, 3] {
                vertices.push(HudVertex {
                    pos: [points[i][0] - x, points[i][1] - y],
                    uv: uv[i],
                    color,
                    depth: points[i][2],
                    glint_uv: [normal, 0.0],
                    cit_tint: u32::MAX,
                    text: 0,
                });
            }
        }
        let start = self.vertices.len();
        native(self);
        if vertices.is_empty() || start == self.vertices.len() {
            return;
        }
        let picture = Arc::new(ItemPicture {
            size: [w, h],
            vertices,
            runs,
        });
        let id = picture.id();
        let clip = clip.map(|c| c.map(f32::to_bits));
        // These runs belong to this item alone, though an item before it may share a material:
        // the renderer skips them once the picture is drawn.
        let first = start as u32;
        let at = self.blends.partition_point(|(range, _)| range.end <= first);
        let native: Vec<_> = self.blends.drain(at..).collect();
        for (range, blend) in native {
            if range.start < first {
                self.blends.push((range.start..first, blend));
            }
            let blend = match blend {
                Blend::ItemModel(material) => Blend::ItemPictureNative(id, material, clip),
                other => other,
            };
            self.blends.push((range.start.max(first)..range.end, blend));
        }
        let start = self.vertices.len();
        self.core_quad(
            [[x, y], [x, y + h], [x + w, y + h], [x + w, y]],
            [[0.0, 1.0], [0.0, 0.0], [1.0, 0.0], [1.0, 1.0]],
            [u32::MAX; 4],
        );
        self.blend_since(start, Blend::ItemPicture(id, clip));
        self.item_pictures.push(picture);
    }
}

impl ItemPicture {
    fn id(&self) -> u64 {
        std::ptr::from_ref(self) as u64
    }
}

struct Surface {
    size: [u32; 2],
    color: wgpu::TextureView,
    depth: wgpu::TextureView,
    group: wgpu::BindGroup,
}

impl Surface {
    fn new(device: &wgpu::Device, pack: &PackText, size: [u32; 2]) -> Option<Self> {
        let make = |label, format, usage| wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
            texture_binding_view_dimension: None,
        };
        use wgpu::{TextureFormat, TextureUsages};
        frame_targets::checked(device, frame_targets::Kind::ItemPicture, || {
            let color = device
                .create_texture(&make(
                    "Oversized GUI item color",
                    TextureFormat::Rgba8Unorm,
                    TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
                ))
                .create_view(&Default::default());
            let depth = device
                .create_texture(&make(
                    "Oversized GUI item depth",
                    TextureFormat::Depth32Float,
                    TextureUsages::RENDER_ATTACHMENT,
                ))
                .create_view(&Default::default());
            let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
                address_mode_u: wgpu::AddressMode::Repeat,
                address_mode_v: wgpu::AddressMode::Repeat,
                ..Default::default()
            });
            let group = pack.texture_group(device, &color, &sampler);
            Self {
                size,
                color,
                depth,
                group,
            }
        })
    }
}

#[derive(Default)]
pub(super) struct Pictures {
    surfaces: Vec<Surface>,
    used: HashMap<u64, usize>,
    vertices: Vec<HudVertex>,
    buffer: Option<wgpu::Buffer>,
}

impl Pictures {
    pub(super) fn clear(&mut self) {
        self.used.clear();
        self.surfaces.clear();
        self.vertices = Vec::new();
        self.buffer = None;
    }

    pub(super) fn group(&self, id: u64) -> Option<&wgpu::BindGroup> {
        self.used.get(&id).map(|&i| &self.surfaces[i].group)
    }

    #[cfg(test)]
    pub(super) fn sizes(&self) -> Vec<[u32; 2]> {
        self.surfaces.iter().map(|s| s.size).collect()
    }

    /// `zoom`: framebuffer pixels per window pixel, over 1 for a scaled screenshot.
    #[expect(
        clippy::too_many_arguments,
        reason = "one argument per GPU object the passes use"
    )]
    pub(super) fn prepare(
        &mut self,
        device: &wgpu::Device,
        uploads: &mut Uploads,
        encoder: &mut wgpu::CommandEncoder,
        batch: &HudBatch,
        zoom: f32,
        item: &Gui,
        pack: Option<&PackText>,
    ) {
        self.used.clear();
        let Some(pack) =
            pack.filter(|_| item.supports_pictures() && !batch.item_pictures.is_empty())
        else {
            self.surfaces.clear();
            return;
        };
        let limit = device.limits().max_texture_dimension_2d;
        // A server can submit an entire GUI full of enormous item models. Bound temporary
        // GPU storage across the frame (RGBA8 and D32), not just each texture's dimensions.
        const PIXEL_BUDGET: u64 = 8 * 1024 * 1024;
        let size_at = |picture: &ItemPicture, scale: f32| {
            let size = picture.size.map(|v| (v * scale).round() as u32);
            (size, u64::from(size[0]) * u64::from(size[1]))
        };
        // A scaled screenshot captures the pictures at its own resolution, unless that would
        // lose one to a limit that the window's resolution stays under.
        let zoomed = batch.scale * zoom;
        let fits = batch
            .item_pictures
            .iter()
            .try_fold(0, |total: u64, picture| {
                let (size, area) = size_at(picture, zoomed);
                let total = total.saturating_add(area);
                (size.iter().all(|&v| v <= limit) && total <= PIXEL_BUDGET).then_some(total)
            });
        let scale = if zoom > 1.0 && fits.is_none() {
            batch.scale
        } else {
            zoomed
        };
        let mut pixels = 0;
        for picture in &batch.item_pictures {
            let (size, area) = size_at(picture, scale);
            if size.iter().any(|&v| v == 0 || v > limit) || area > PIXEL_BUDGET - pixels {
                continue;
            }
            let bytes = (picture.vertices.len() * std::mem::size_of::<HudVertex>()) as u64;
            if self.buffer.as_ref().is_none_or(|b| b.size() < bytes) {
                let capacity = bytes.next_power_of_two();
                if capacity > device.limits().max_buffer_size {
                    continue;
                }
                let Some(buffer) =
                    frame_targets::checked(device, frame_targets::Kind::ItemPicture, || {
                        device.create_buffer(&wgpu::BufferDescriptor {
                            label: Some("Oversized GUI item model"),
                            size: capacity,
                            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                            mapped_at_creation: false,
                        })
                    })
                else {
                    continue;
                };
                self.buffer = Some(buffer);
            }
            let i = self.used.len();
            if self.surfaces.get(i).is_none_or(|s| s.size != size) {
                let Some(surface) = Surface::new(device, pack, size) else {
                    continue;
                };
                if i == self.surfaces.len() {
                    self.surfaces.push(surface);
                } else {
                    self.surfaces[i] = surface;
                }
            }
            pixels += area;
            let surface = &self.surfaces[i];
            self.vertices.clear();
            self.vertices
                .extend(picture.vertices.iter().map(|v| HudVertex {
                    pos: v.pos.map(|p| p * scale),
                    // The clip planes stay where the window has them: depth at a
                    // screenshot's zoom would cut off faces the window draws.
                    depth: v.depth * batch.scale,
                    ..*v
                }));
            let buffer = self.buffer.as_ref().expect("picture vertex storage");
            uploads.buffer(encoder, buffer, 0, bytemuck::cast_slice(&self.vertices));
            for light in 0..2 {
                item.prepare_projection(uploads, encoder, batch, size, 1.0, light, true);
            }
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Oversized GUI item picture"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &surface.color,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &surface.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_vertex_buffer(0, buffer.slice(..));
            for (run, material) in &picture.runs {
                item.draw_picture(&mut pass, run.clone(), *material);
            }
            self.used.insert(picture.id(), i);
        }
        self.surfaces.truncate(self.used.len());
    }
}

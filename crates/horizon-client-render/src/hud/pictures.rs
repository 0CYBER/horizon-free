//! On-demand GUI pictures. The atlas keeps weak references; only a frame and
//! the renderer keep decoded pixels/textures alive, so leaving the screen frees both.
use super::*;
use std::sync::{
    Weak,
    atomic::{AtomicU64, Ordering},
};

pub struct Picture {
    pub(super) id: u64,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) pixels: Vec<u8>,
    pub(super) flags: TextureFlags,
}

#[derive(Default)]
pub(super) struct Cache {
    roots: Vec<crate::resource_source::ResourceSource>,
    entries: HashMap<String, Option<Weak<Picture>>>,
    /// Standalone textures loaded by exact resource id (`namespace` -> `path`),
    /// strongly held for the lifetime of this atlas generation (until resource reload).
    standalone: HashMap<String, HashMap<String, Arc<Picture>>>,
    /// Shared 16x16 missing texture for absent/undecodable standalone ids in this generation.
    missing: Option<Arc<Picture>>,
}

fn next_picture_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

pub(super) fn sampler_descriptor(flags: TextureFlags) -> wgpu::SamplerDescriptor<'static> {
    let filter = if flags.blur {
        wgpu::FilterMode::Linear
    } else {
        wgpu::FilterMode::Nearest
    };
    let address = if flags.clamp {
        wgpu::AddressMode::ClampToEdge
    } else {
        wgpu::AddressMode::Repeat
    };
    wgpu::SamplerDescriptor {
        mag_filter: filter,
        min_filter: filter,
        address_mode_u: address,
        address_mode_v: address,
        ..Default::default()
    }
}

impl Cache {
    pub(super) fn new(
        root: &crate::resource_source::ResourceSource,
        defaults: &crate::resource_source::ResourceSource,
    ) -> Self {
        Self {
            roots: vec![root.clone(), defaults.clone()],
            entries: HashMap::new(),
            standalone: HashMap::new(),
            missing: None,
        }
    }
    fn missing_picture(&mut self) -> Arc<Picture> {
        self.missing
            .get_or_insert_with(|| {
                Arc::new(Picture {
                    id: next_picture_id(),
                    width: 16,
                    height: 16,
                    pixels: missing_image(),
                    flags: TextureFlags::default(),
                })
            })
            .clone()
    }
    fn get_standalone(&mut self, namespace: &str, path: &str) -> Arc<Picture> {
        if let Some(picture) = self
            .standalone
            .get(namespace)
            .and_then(|by_path| by_path.get(path))
        {
            return picture.clone();
        }
        let picture = self
            .load_standalone(namespace, path)
            .unwrap_or_else(|| self.missing_picture());
        self.standalone
            .entry(namespace.to_owned())
            .or_default()
            .insert(path.to_owned(), picture.clone());
        picture
    }
    fn load_standalone(&self, namespace: &str, path: &str) -> Option<Arc<Picture>> {
        if !crate::resource_source::stays_inside(namespace)
            || !crate::resource_source::stays_inside(path)
        {
            return None;
        }
        let resource_path = format!("assets/{namespace}/{path}");
        if !crate::resource_source::stays_inside(&resource_path) {
            return None;
        }
        let (winning_root, bytes) = self
            .roots
            .iter()
            .enumerate()
            .find_map(|(i, root)| root.read(&resource_path).ok().map(|bytes| (i, bytes)))?;
        let (width, height, pixels) = decode_bytes(&bytes).ok()?;
        let mcmeta_path = format!("{resource_path}.mcmeta");
        let flags = match self.roots[..=winning_root]
            .iter()
            .find_map(|root| root.read(&mcmeta_path).ok())
        {
            Some(mcmeta_bytes) => TextureFlags::parse_mcmeta(&mcmeta_bytes)?,
            None => TextureFlags::default(),
        };
        Some(Arc::new(Picture {
            id: next_picture_id(),
            width,
            height,
            pixels,
            flags,
        }))
    }
    fn get(&mut self, name: &str) -> Option<Arc<Picture>> {
        if let Some(cached) = self.entries.get(name) {
            let weak = cached.as_ref()?;
            if let Some(image) = weak.upgrade() {
                return Some(image);
            }
        }
        let image = self
            .roots
            .iter()
            .find_map(|root| {
                let path = crate::atlas_sources::texture_resource(name, "textures");
                let image = decode_resource(root, &path).ok()?;
                let flags = root
                    .read_to_string(&format!("{path}.mcmeta"))
                    .ok()
                    .as_deref()
                    .and_then(TextureFlags::from_mcmeta)
                    .unwrap_or_default();
                Some((image, flags))
            })
            .map(|((width, height, pixels), flags)| {
                Arc::new(Picture {
                    id: next_picture_id(),
                    width,
                    height,
                    pixels,
                    flags,
                })
            });
        self.entries
            .insert(name.into(), image.as_ref().map(Arc::downgrade));
        image
    }
}

impl HudBatch {
    /// Draw a full GUI picture at its exact place in the HUD's ordered runs.
    pub fn picture(
        &mut self,
        atlas: &HudAtlas,
        name: &str,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        tint: u32,
    ) {
        let Some(picture) = atlas.pictures.lock().unwrap().get(name) else {
            return;
        };
        let start = self.vertices.len();
        self.rect_uv(
            x,
            y,
            w,
            h,
            Rect {
                u0: 0.0,
                v0: 0.0,
                u1: 1.0,
                v1: 1.0,
                w: picture.width,
                h: picture.height,
            },
            tint,
        );
        self.blend_since(start, Blend::Picture(picture.id));
        if !self.pictures.iter().any(|p| p.id == picture.id) {
            self.pictures.push(picture);
        }
    }

    /// Draw a standalone texture resource (`assets/<namespace>/<path>`) with `innerBlit` UVs.
    /// Absent or undecodable textures draw vanilla's 16x16 missing texture in place.
    #[allow(clippy::too_many_arguments)]
    pub fn standalone_texture(
        &mut self,
        atlas: &HudAtlas,
        id: &mod_api::Identifier,
        [x, y, w, h]: [f32; 4],
        [u, v]: [f32; 2],
        [src_w, src_h]: [f32; 2],
        [tex_w, tex_h]: [f32; 2],
        tint: u32,
    ) {
        if tex_w == 0.0 || tex_h == 0.0 || !u.is_finite() || !v.is_finite() {
            return;
        }
        let u0 = u / tex_w;
        let v0 = v / tex_h;
        let u1 = (u + src_w) / tex_w;
        let v1 = (v + src_h) / tex_h;
        if !(u0.is_finite() && v0.is_finite() && u1.is_finite() && v1.is_finite()) {
            return;
        }
        let picture = atlas
            .pictures
            .lock()
            .unwrap()
            .get_standalone(id.namespace(), id.path());
        let start = self.vertices.len();
        self.rect_uv(
            x,
            y,
            w,
            h,
            Rect {
                u0,
                v0,
                u1,
                v1,
                w: picture.width,
                h: picture.height,
            },
            tint,
        );
        self.blend_since(start, Blend::Picture(picture.id));
        if !self.pictures.iter().any(|p| p.id == picture.id) {
            self.pictures.push(picture);
        }
    }

    /// `GuiGraphicsExtractor.blit`: the source rectangle and target size are independent.
    /// The native path uses atlas UVs. A pack's `GUI_TEXTURED` program instead receives
    /// `BlitRenderState`'s one quad with the original texture alone bound as `Sampler0`.
    #[allow(clippy::too_many_arguments)]
    pub fn pack_blit(
        &mut self,
        atlas: &HudAtlas,
        texture: &str,
        [x, y, w, h]: [f32; 4],
        [u, v, sw, sh]: [f32; 4],
        [tw, th]: [f32; 2],
        color: u32,
        native: impl FnOnce(&mut Self),
    ) {
        let start = self.vertices.len();
        native(self);
        if atlas.blit_shader.is_none() || w <= 0.0 || h <= 0.0 {
            return;
        }
        let Some(picture) = atlas.pictures.lock().unwrap().get(texture) else {
            return;
        };
        self.blend_since(start, Blend::PackBlitNative(picture.id));
        let start = self.vertices.len();
        self.core_quad(
            [[x, y], [x, y + h], [x + w, y + h], [x + w, y]],
            [
                [u / tw, v / th],
                [u / tw, (v + sh) / th],
                [(u + sw) / tw, (v + sh) / th],
                [(u + sw) / tw, v / th],
            ],
            [color; 4],
        );
        self.blend_since(start, Blend::PackBlit(picture.id));
        if !self.pictures.iter().any(|p| p.id == picture.id) {
            self.pictures.push(picture);
        }
    }

    /// `GuiGraphicsExtractor.innerBlit` for a standalone texture's region, not a GUI atlas sprite.
    /// The fallback keeps the baked atlas sample, cut as `dims` says; it never loads the
    /// standalone image.
    pub fn texture_blit(
        &mut self,
        atlas: &HudAtlas,
        texture: &str,
        dest: [f32; 4],
        source: [f32; 2],
        dims: [f32; 2],
    ) {
        self.texture_blit_tinted(atlas, texture, dest, source, dims, u32::MAX);
    }

    /// [`Self::texture_blit`] tinted with `color` (`GuiGraphicsExtractor.blit`'s
    /// last argument, as `LogoRenderer` passes `ARGB.white(fade)`).
    pub fn texture_blit_tinted(
        &mut self,
        atlas: &HudAtlas,
        texture: &str,
        dest: [f32; 4],
        source: [f32; 2],
        dims: [f32; 2],
        color: u32,
    ) {
        self.texture_blit_cut(atlas, texture, dest, source, dims, false, color);
    }

    /// [`Self::texture_blit`] whose fallback cuts the baked sprite by its own pixel size
    /// (`Rect.w`, `Rect.h`), as these screens always did; only the pack's shader gets `dims`.
    pub fn texture_blit_baked(
        &mut self,
        atlas: &HudAtlas,
        texture: &str,
        dest: [f32; 4],
        source: [f32; 2],
        dims: [f32; 2],
    ) {
        self.texture_blit_cut(atlas, texture, dest, source, dims, true, u32::MAX);
    }

    fn texture_blit_cut(
        &mut self,
        atlas: &HudAtlas,
        texture: &str,
        dest: [f32; 4],
        [u, v]: [f32; 2],
        dims: [f32; 2],
        baked: bool,
        color: u32,
    ) {
        let [x, y, w, h] = dest;
        self.pack_blit(atlas, texture, dest, [u, v, w, h], dims, color, |batch| {
            if let Some(mut r) = atlas.sprites.get(texture).copied() {
                let [tw, th] = if baked {
                    [r.w as f32, r.h as f32]
                } else {
                    dims
                };
                let (du, dv) = ((r.u1 - r.u0) / tw, (r.v1 - r.v0) / th);
                r.u0 += u * du;
                r.v0 += v * dv;
                r.u1 = r.u0 + w * du;
                r.v1 = r.v0 + h * dv;
                batch.rect_uv(x, y, w, h, r, color);
            }
        });
    }
}

impl HudRenderer {
    pub(super) fn draw_picture(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        id: u64,
        range: std::ops::Range<u32>,
        coverage: bool,
    ) {
        if let Some((_, group)) = self.pictures.get(&id) {
            pass.set_bind_group(0, group, &[]);
            pass.set_pipeline(self.picture_pipeline.get(coverage));
            pass.draw(range, 0..1);
            pass.set_bind_group(0, &self.group, &[]);
        }
    }

    pub(super) fn draw_dynamic_texture(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        handle: u32,
        range: std::ops::Range<u32>,
        pipeline: &wgpu::RenderPipeline,
    ) {
        let group = self
            .dynamic_groups
            .get(&handle)
            .map(|(_, g)| g)
            .or(self.dynamic_missing_group.as_ref());
        if let Some(group) = group {
            pass.set_bind_group(0, group, &[]);
            pass.set_pipeline(pipeline);
            pass.draw(range, 0..1);
            pass.set_bind_group(0, &self.group, &[]);
        }
    }

    pub(super) fn prepare_dynamic_textures(
        &mut self,
        device: &wgpu::Device,
        uploads: &mut crate::gfx::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        batch: &HudBatch,
    ) {
        let Some(store_arc) = batch.dynamic_store.as_ref() else {
            return;
        };
        let mut store = store_arc.lock().unwrap();
        let mut needed: Vec<u32> = Vec::new();
        for (_, blend) in &batch.blends {
            let handle = match *blend {
                Blend::DynamicTexture(h) | Blend::DepthDynamicTexture(_, h, _) => h,
                _ => continue,
            };
            if !needed.contains(&handle) {
                needed.push(handle);
            }
        }
        self.dynamic_groups
            .retain(|handle, _| needed.contains(handle));
        if needed.is_empty() {
            return;
        }
        let sampler = store.sampler(device);
        let make_group = |view: &wgpu::TextureView, label: &'static str| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.uniform.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(&self.atlas_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::Sampler(&sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 5,
                        resource: wgpu::BindingResource::Sampler(&sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 6,
                        resource: wgpu::BindingResource::TextureView(&self.atlas_view),
                    },
                ],
            })
        };
        for handle in needed {
            let (view, rev) = store.view_and_revision(device, uploads, encoder, handle);
            if rev == 0 {
                self.dynamic_groups.remove(&handle);
                if self.dynamic_missing_group.is_none() {
                    self.dynamic_missing_group = Some(make_group(&view, "HUD dynamic missing"));
                }
                continue;
            }
            let cached = self
                .dynamic_groups
                .get(&handle)
                .is_some_and(|(r, _)| *r == rev);
            if !cached {
                self.dynamic_groups
                    .insert(handle, (rev, make_group(&view, "HUD dynamic texture")));
            }
        }
    }

    pub(super) fn prepare_pictures(
        &mut self,
        device: &wgpu::Device,
        uploads: &mut crate::gfx::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        batch: &HudBatch,
    ) {
        self.pictures.retain(|id, (picture, _)| {
            batch.pictures.iter().any(|p| p.id == *id) || Arc::strong_count(picture) > 1
        });
        self.pack_blit_groups
            .retain(|id, _| self.pictures.contains_key(id));
        for picture in &batch.pictures {
            if picture.width > device.limits().max_texture_dimension_2d
                || picture.height > device.limits().max_texture_dimension_2d
            {
                continue;
            }
            self.pictures.entry(picture.id).or_insert_with(|| {
                let texture = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("GUI picture"),
                    size: wgpu::Extent3d {
                        width: picture.width,
                        height: picture.height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                });
                uploads.texture(
                    encoder,
                    texture.as_image_copy(),
                    picture.width,
                    picture.height,
                    &picture.pixels,
                );
                let view = texture.create_view(&Default::default());
                let sampler = device.create_sampler(&sampler_descriptor(picture.flags));
                if let Some(pack) = &self.pack_blit {
                    self.pack_blit_groups
                        .insert(picture.id, pack.texture_group(device, &view, &sampler));
                }
                let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("GUI picture"),
                    layout: &self.layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: self.uniform.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::Sampler(&sampler),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::TextureView(&self.atlas_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 4,
                            resource: wgpu::BindingResource::Sampler(&sampler),
                        },
                        wgpu::BindGroupEntry {
                            binding: 5,
                            resource: wgpu::BindingResource::Sampler(&sampler),
                        },
                        wgpu::BindGroupEntry {
                            binding: 6,
                            resource: wgpu::BindingResource::TextureView(&self.atlas_view),
                        },
                    ],
                });
                (picture.clone(), group)
            });
        }
    }
}

#[cfg(test)]
mod tests;

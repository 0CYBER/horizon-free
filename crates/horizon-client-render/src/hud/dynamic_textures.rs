//! Client mods' dynamic textures (`ClientRenderClientHost::create_dynamic_texture`,
//! `create_dynamic_texture_with`, `update_dynamic_texture`, `update_dynamic_texture_region`,
//! `free_dynamic_texture`, vanilla's `DynamicTexture` registered in the `TextureManager`).
//!
//! Each live dynamic texture owns a standalone `Rgba8Unorm` GPU texture (one mip, nearest
//! filtering and repeat addressing unless `create_dynamic_texture_with` selected another sampler)
//! keyed by id, under a per-mod budget of [`DYNAMIC_TEXTURE_MOD_IMAGES`] live images and
//! [`DYNAMIC_TEXTURE_MOD_BYTES`] live pixel bytes, with the same byte budget bounding pixel copies
//! queued for the next frame. Mutations are validated on the client thread and
//! queued as [`DynamicTextureCommand`]s; the renderer applies them in FIFO order into a shared
//! [`DynamicTextureGpuStore`] before drawing, so live GPU textures survive resource reloads and
//! renderer rebuilds on the same device until explicitly released (or the owning mod is unloaded /
//! device is lost).

use super::{HudAtlas, Rect, gui_sprite::atlas_key_of_gui_sprite};
use crate::gfx::upload::Uploads;
use mod_api::{
    DYNAMIC_TEXTURE_MOD_BYTES, DYNAMIC_TEXTURE_MOD_IMAGES, DynamicTextureAddress,
    DynamicTextureBudget, DynamicTextureError, DynamicTextureFilter, DynamicTextureSampler,
    Identifier,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};

/// Default maximum texture dimension before a GPU device reports its `max_texture_dimension_2d`.
const DEFAULT_MAX_SIDE: u32 = 8192;

/// Maximum bytes per row-band upload when staging a texture through [`Uploads::texture`], keeping
/// every staging allocation within one regular staging chunk (1 MiB) so large textures never
/// require a single oversized staging buffer.
const UPLOAD_BAND_BYTES: usize = 1 << 20;

/// Entity render-type kind for [`DynamicRenderTypes`] (`RenderAssets::entity_solid`,
/// `entity_cutout`, `entity_translucent`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DynamicRenderTypeKind {
    /// Back-face culled, depth-writing (`RenderTypes.entitySolid`).
    EntitySolid,
    /// Back-face culled, alpha-tested, depth-writing (`RenderTypes.entityCutout`).
    EntityCutout,
    /// Two-sided, alpha-blended, sorted far-to-near (`RenderTypes.entityTranslucent`).
    EntityTranslucent,
}

/// Memoized table of `(DynamicRenderTypeKind, texture_id) -> RenderTypeRef` handles.
/// Survives resource reloads so mods can resolve render types once and reuse them across frames.
#[derive(Default)]
pub struct DynamicRenderTypes {
    by_key: HashMap<(DynamicRenderTypeKind, String), u64>,
    by_id: Vec<(DynamicRenderTypeKind, String)>,
}

impl DynamicRenderTypes {
    /// Returns the memoized [`mod_api::RenderTypeRef`] for `(kind, texture)`.
    pub fn intern(
        &mut self,
        kind: DynamicRenderTypeKind,
        texture: &Identifier,
    ) -> mod_api::RenderTypeRef {
        let name = texture.to_string();
        if let Some(&id) = self.by_key.get(&(kind, name.clone())) {
            return mod_api::__private::built::render_type_ref(id);
        }
        let id = (self.by_id.len() + 1) as u64;
        self.by_id.push((kind, name.clone()));
        self.by_key.insert((kind, name), id);
        mod_api::__private::built::render_type_ref(id)
    }

    /// Resolves a [`mod_api::RenderTypeRef`] back to its kind and texture id string.
    pub fn get(&self, rt: mod_api::RenderTypeRef) -> Option<(DynamicRenderTypeKind, &str)> {
        use mod_api::__private::game::Fields as _;
        let id = rt.fields().id;
        let idx = usize::try_from(id.checked_sub(1)?).ok()?;
        let (kind, name) = self.by_id.get(idx)?;
        Some((*kind, name.as_str()))
    }
}

/// A validated dynamic-texture mutation queued on the client thread and applied in FIFO order by
/// [`DynamicTextureGpuStore::apply`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DynamicTextureCommand {
    /// Allocate a standalone `Rgba8Unorm` GPU texture for `handle` with `sampler` filtering and
    /// addressing, and upload `pixels`.
    Create {
        handle: u32,
        size: [u32; 2],
        pixels: Vec<u8>,
        sampler: DynamicTextureSampler,
    },
    /// Replace the full contents of `handle` (reallocating if `size` changed).
    Update {
        handle: u32,
        size: [u32; 2],
        pixels: Vec<u8>,
    },
    /// Upload a sub-rectangle at `origin` of size `size` into `handle`.
    UpdateRegion {
        handle: u32,
        origin: [u32; 2],
        size: [u32; 2],
        pixels: Vec<u8>,
    },
    /// Release `handle` and drop its GPU texture.
    Release { handle: u32 },
}

struct GpuDynamicTexture {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    size: [u32; 2],
    revision: u64,
    sampler: DynamicTextureSampler,
}

/// Shared GPU-side store of standalone dynamic textures.
///
/// Held behind `Arc<Mutex<Self>>` so successive renderers on the same `wgpu::Device` (across
/// resource reloads or settings rebuilds) keep every live dynamic texture without re-uploading
/// from a CPU copy.
pub struct DynamicTextureGpuStore {
    textures: HashMap<u32, GpuDynamicTexture>,
    missing: Option<(wgpu::Texture, wgpu::TextureView)>,
    samplers: [Option<wgpu::Sampler>; 4],
    next_revision: u64,
}

impl Default for DynamicTextureGpuStore {
    fn default() -> Self {
        Self {
            textures: HashMap::new(),
            missing: None,
            samplers: [None, None, None, None],
            next_revision: 1,
        }
    }
}

impl DynamicTextureGpuStore {
    pub(crate) fn revision(&self, handle: u32) -> Option<u64> {
        self.textures.get(&handle).map(|t| t.revision)
    }

    /// Applies queued dynamic texture commands in exact submission order.
    pub fn apply(
        &mut self,
        device: &wgpu::Device,
        uploads: &mut Uploads,
        encoder: &mut wgpu::CommandEncoder,
        commands: &[DynamicTextureCommand],
    ) {
        let max_dim = device.limits().max_texture_dimension_2d;
        for cmd in commands {
            match cmd {
                DynamicTextureCommand::Create {
                    handle,
                    size,
                    pixels,
                    sampler,
                } => {
                    if let Some(tex) = self.create_gpu_texture(
                        device, uploads, encoder, *size, pixels, max_dim, *sampler,
                    ) {
                        self.textures.insert(*handle, tex);
                    } else {
                        self.textures.remove(handle);
                    }
                }
                DynamicTextureCommand::Update {
                    handle,
                    size,
                    pixels,
                } => {
                    let same_size = self.textures.get(handle).is_some_and(|t| t.size == *size);
                    if same_size {
                        if let Some(tex) = self.textures.get(handle) {
                            upload_rgba_bands(
                                uploads,
                                encoder,
                                &tex.texture,
                                [0, 0],
                                *size,
                                pixels,
                            );
                        }
                    } else {
                        let sampler = self
                            .textures
                            .get(handle)
                            .map(|tex| tex.sampler)
                            .unwrap_or_default();
                        if let Some(tex) = self.create_gpu_texture(
                            device, uploads, encoder, *size, pixels, max_dim, sampler,
                        ) {
                            self.textures.insert(*handle, tex);
                        } else {
                            self.textures.remove(handle);
                        }
                    }
                }
                DynamicTextureCommand::UpdateRegion {
                    handle,
                    origin,
                    size,
                    pixels,
                } => {
                    if let Some(tex) = self.textures.get(handle)
                        && origin[0]
                            .checked_add(size[0])
                            .is_some_and(|e| e <= tex.size[0])
                        && origin[1]
                            .checked_add(size[1])
                            .is_some_and(|e| e <= tex.size[1])
                    {
                        upload_rgba_bands(uploads, encoder, &tex.texture, *origin, *size, pixels);
                    }
                }
                DynamicTextureCommand::Release { handle } => {
                    self.textures.remove(handle);
                }
            }
        }
    }

    fn create_gpu_texture(
        &mut self,
        device: &wgpu::Device,
        uploads: &mut Uploads,
        encoder: &mut wgpu::CommandEncoder,
        size: [u32; 2],
        pixels: &[u8],
        max_dim: u32,
        sampler: DynamicTextureSampler,
    ) -> Option<GpuDynamicTexture> {
        if size[0] == 0 || size[1] == 0 || size[0] > max_dim || size[1] > max_dim {
            return None;
        }
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Dynamic texture"),
            size: wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        upload_rgba_bands(uploads, encoder, &texture, [0, 0], size, pixels);
        let view = texture.create_view(&Default::default());
        let revision = self.next_revision;
        self.next_revision = self.next_revision.wrapping_add(1).max(1);
        Some(GpuDynamicTexture {
            texture,
            view,
            size,
            revision,
            sampler,
        })
    }

    /// Returns the live texture view, its sampler and its creation revision, or vanilla's 16x16
    /// missing texture with the default sampler (revision 0) if `handle` was released or failed to
    /// allocate.
    pub fn view_sampler_and_revision(
        &mut self,
        device: &wgpu::Device,
        uploads: &mut Uploads,
        encoder: &mut wgpu::CommandEncoder,
        handle: u32,
    ) -> (wgpu::TextureView, wgpu::Sampler, u64) {
        let live = self
            .textures
            .get(&handle)
            .map(|tex| (tex.view.clone(), tex.revision, tex.sampler));
        if let Some((view, revision, sampler)) = live {
            let sampler = self.sampler_for(device, sampler);
            return (view, sampler, revision);
        }
        let view = self.missing_view(device, uploads, encoder).clone();
        let sampler = self.sampler_for(device, DynamicTextureSampler::default());
        (view, sampler, 0)
    }

    /// The sampler for `sampler`'s filter and address choices, created once per pair.
    pub fn sampler_for(
        &mut self,
        device: &wgpu::Device,
        sampler: DynamicTextureSampler,
    ) -> wgpu::Sampler {
        let slot = sampler_slot(sampler);
        self.samplers[slot]
            .get_or_insert_with(|| {
                let filter = match sampler.filter {
                    DynamicTextureFilter::Nearest => wgpu::FilterMode::Nearest,
                    DynamicTextureFilter::Linear => wgpu::FilterMode::Linear,
                };
                let address = match sampler.address {
                    DynamicTextureAddress::Repeat => wgpu::AddressMode::Repeat,
                    DynamicTextureAddress::ClampToEdge => wgpu::AddressMode::ClampToEdge,
                };
                device.create_sampler(&wgpu::SamplerDescriptor {
                    label: Some("Dynamic texture sampler"),
                    address_mode_u: address,
                    address_mode_v: address,
                    address_mode_w: address,
                    mag_filter: filter,
                    min_filter: filter,
                    mipmap_filter: wgpu::MipmapFilterMode::Nearest,
                    ..Default::default()
                })
            })
            .clone()
    }

    /// The default nearest-filtered, repeating sampler.
    pub fn sampler(&mut self, device: &wgpu::Device) -> wgpu::Sampler {
        self.sampler_for(device, DynamicTextureSampler::default())
    }

    /// Drops all GPU objects when the `wgpu::Device` is recreated.
    pub fn reset_for_device_loss(&mut self) {
        self.textures.clear();
        self.missing = None;
        self.samplers = [None, None, None, None];
    }

    fn missing_view(
        &mut self,
        device: &wgpu::Device,
        uploads: &mut Uploads,
        encoder: &mut wgpu::CommandEncoder,
    ) -> &wgpu::TextureView {
        if self.missing.is_none() {
            let mut pixels = vec![0u8; 16 * 16 * 4];
            for y in 0..16usize {
                for x in 0..16usize {
                    let magenta = (x < 8) ^ (y < 8);
                    let color = if magenta {
                        [0xF8, 0x00, 0xF8, 0xFF]
                    } else {
                        [0x00, 0x00, 0x00, 0xFF]
                    };
                    pixels[(y * 16 + x) * 4..][..4].copy_from_slice(&color);
                }
            }
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Dynamic missing texture"),
                size: wgpu::Extent3d {
                    width: 16,
                    height: 16,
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
            uploads.texture(encoder, texture.as_image_copy(), 16, 16, &pixels);
            let view = texture.create_view(&Default::default());
            self.missing = Some((texture, view));
        }
        &self
            .missing
            .as_ref()
            .expect("missing texture initialized")
            .1
    }
}

/// Uploads tightly packed RGBA8 `pixels` of `[width, height]` to `texture` at `origin` in row
/// bands capped at [`UPLOAD_BAND_BYTES`], so large textures never require an oversized staging
/// buffer.
pub fn upload_rgba_bands(
    uploads: &mut Uploads,
    encoder: &mut wgpu::CommandEncoder,
    texture: &wgpu::Texture,
    origin: [u32; 2],
    [width, height]: [u32; 2],
    pixels: &[u8],
) {
    if width == 0 || height == 0 {
        return;
    }
    let row_bytes = width as usize * 4;
    let padded_row = row_bytes.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize);
    let band_rows = (UPLOAD_BAND_BYTES / padded_row).max(1) as u32;
    let mut y = 0u32;
    while y < height {
        let rows = (height - y).min(band_rows);
        let start = y as usize * row_bytes;
        let end = (y + rows) as usize * row_bytes;
        uploads.texture(
            encoder,
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: origin[0],
                    y: origin[1] + y,
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            width,
            rows,
            &pixels[start..end],
        );
        y += rows;
    }
}

struct Entry {
    owner: Box<str>,
    handle: u32,
    size: [u32; 2],
    nearest: bool,
    cutout_skin: bool,
}

// Fractional alpha, including from filtering, needs the per-quad sort.
fn cutout_skin(size: [u32; 2], nearest: bool, rgba: &[u8]) -> bool {
    nearest && size == [64, 64] && cutout_alpha(rgba)
}

fn cutout_alpha(rgba: &[u8]) -> bool {
    rgba.as_chunks::<4>()
        .0
        .iter()
        .all(|p| matches!(p[3], 0 | 255))
}

/// Client-thread table of live mod dynamic textures and their pending GPU commands.
pub struct DynamicTextures {
    entries: BTreeMap<String, Entry>,
    next_handle: u32,
    max_side: u32,
    pending: Vec<DynamicTextureCommand>,
    /// Per-owner live image budget; production never changes it from the vocab constant.
    mod_images: u32,
    /// Per-owner live pixel byte budget; also bounds queued pixel copies. Production never
    /// changes it from the vocab constant.
    mod_bytes: u64,
    /// Per-owner bytes of the pixel copies currently in `pending`. Kept explicit because a
    /// queued command carries only a handle, so an entry freed before the drain cannot be used
    /// to recover its bytes.
    queued_bytes: HashMap<Box<str>, u64>,
    gpu: Arc<Mutex<DynamicTextureGpuStore>>,
}

impl Default for DynamicTextures {
    fn default() -> Self {
        Self {
            entries: BTreeMap::new(),
            next_handle: 1,
            max_side: DEFAULT_MAX_SIDE,
            pending: Vec::new(),
            mod_images: DYNAMIC_TEXTURE_MOD_IMAGES,
            mod_bytes: DYNAMIC_TEXTURE_MOD_BYTES,
            queued_bytes: HashMap::new(),
            gpu: Arc::new(Mutex::new(DynamicTextureGpuStore::default())),
        }
    }
}

impl DynamicTextures {
    /// Updates the maximum allowed texture side from the live GPU device.
    pub fn set_max_side(&mut self, max_side: u32) {
        self.max_side = max_side.max(1);
    }

    /// Returns the shared GPU texture store (survives resource reloads and renderer rebuilds).
    pub fn gpu_store(&self) -> Arc<Mutex<DynamicTextureGpuStore>> {
        Arc::clone(&self.gpu)
    }

    /// Clears all live entries and queued commands after GPU device loss, returning all room.
    pub fn on_device_lost(&mut self) {
        self.entries.clear();
        self.pending.clear();
        self.queued_bytes.clear();
        self.gpu.lock().unwrap().reset_for_device_loss();
    }

    /// Drains queued commands for the renderer to apply before drawing this frame.
    pub fn take_commands(&mut self) -> Vec<DynamicTextureCommand> {
        self.queued_bytes.clear();
        std::mem::take(&mut self.pending)
    }

    /// Live image count and pixel bytes `owner` holds in `entries`.
    fn live_usage(&self, owner: &str) -> (u32, u64) {
        let mut images = 0u32;
        let mut bytes = 0u64;
        for entry in self.entries.values() {
            if entry.owner.as_ref() == owner {
                images += 1;
                bytes += pixel_bytes(entry.size);
            }
        }
        (images, bytes)
    }

    /// Pixel bytes `owner` has queued in `pending`, defaulting to zero.
    fn queued(&self, owner: &str) -> u64 {
        self.queued_bytes.get(owner).copied().unwrap_or(0)
    }

    fn add_queued(&mut self, owner: &str, bytes: u64) {
        if bytes != 0 {
            *self.queued_bytes.entry(owner.into()).or_insert(0) += bytes;
        }
    }

    fn sub_queued(&mut self, owner: &str, bytes: u64) {
        if let Some(total) = self.queued_bytes.get_mut(owner) {
            *total = total.saturating_sub(bytes);
            if *total == 0 {
                self.queued_bytes.remove(owner);
            }
        }
    }

    /// Sum of pixel lengths of the pending Create/Update/UpdateRegion commands for `handle`.
    fn queued_for_handle(&self, handle: u32) -> u64 {
        self.pending
            .iter()
            .filter(|command| command_handle(command) == handle)
            .filter_map(pending_pixels)
            .map(|pixels| pixels.len() as u64)
            .sum()
    }

    /// Looks up any live dynamic texture by its canonical id (no owner check on draw).
    pub fn lookup(&self, name: &str) -> Option<(u32, [u32; 2])> {
        let entry = self.entries.get(name)?;
        Some((entry.handle, entry.size))
    }

    /// The standalone texture of an avatar and whether its pixels can
    /// draw in one depth-writing run without sorting the model's quads.
    pub fn player_skin(&self, name: &str) -> Option<(u32, bool)> {
        let entry = self.entries.get(name)?;
        Some((entry.handle, entry.cutout_skin))
    }

    /// Returns the handle for a caller-owned live dynamic texture of exact `size`.
    pub fn owned_handle(&self, owner: Option<&str>, name: &str, size: [u32; 2]) -> Option<u32> {
        let entry = self.entries.get(name)?;
        (Some(entry.owner.as_ref()) == owner && entry.size == size).then_some(entry.handle)
    }

    /// The sprite for any live dynamic texture of the required size. Unlike
    /// `owned_handle` there is no owner check: skins are meant to be shared, so any mod may
    /// wear another mod's live 64x64 texture as its skin. A standalone texture has no atlas
    /// region, so the full texture is its own region.
    pub fn live_sprite(&self, _atlas: &HudAtlas, name: &str, size: [u32; 2]) -> Option<Rect> {
        let entry = self.entries.get(name)?;
        if entry.size != size {
            return None;
        }
        Some(Rect {
            u0: 0.0,
            v0: 0.0,
            u1: 1.0,
            v1: 1.0,
            w: size[0],
            h: size[1],
        })
    }

    /// Creates a new standalone dynamic texture `id` owned by `owner` with initial `rgba` pixels
    /// and the default nearest/repeat sampler.
    pub fn create(
        &mut self,
        atlas: &HudAtlas,
        owner: Option<&str>,
        id: &Identifier,
        size: [u32; 2],
        rgba: &[u8],
    ) -> Result<(), DynamicTextureError> {
        self.create_with_sampler(
            atlas,
            owner,
            id,
            size,
            rgba,
            DynamicTextureSampler::default(),
        )
    }

    /// Creates a new standalone dynamic texture `id` owned by `owner` with initial `rgba` pixels
    /// and explicit `sampler` filtering and addressing.
    pub fn create_with_sampler(
        &mut self,
        atlas: &HudAtlas,
        owner: Option<&str>,
        id: &Identifier,
        size: [u32; 2],
        rgba: &[u8],
        sampler: DynamicTextureSampler,
    ) -> Result<(), DynamicTextureError> {
        let owner = owned(owner, id)?;
        self.check_size(size, rgba.len())?;
        let name = id.to_string();
        if clashes(&name, |key| {
            self.entries.contains_key(key)
                || atlas.sprites.contains_key(key)
                || atlas.has_gui_sprite(key)
        }) {
            return Err(DynamicTextureError::NameTaken);
        }
        let new_bytes = pixel_bytes(size);
        let (live_images, live_bytes) = self.live_usage(owner);
        if live_images >= self.mod_images
            || live_bytes + new_bytes > self.mod_bytes
            || self.queued(owner) + new_bytes > self.mod_bytes
        {
            return Err(DynamicTextureError::OverBudget);
        }
        let handle = self.alloc_handle();
        let nearest = sampler.filter == DynamicTextureFilter::Nearest;
        self.entries.insert(
            name,
            Entry {
                owner: owner.into(),
                handle,
                size,
                nearest,
                cutout_skin: cutout_skin(size, nearest, rgba),
            },
        );
        self.pending.push(DynamicTextureCommand::Create {
            handle,
            size,
            pixels: rgba.to_vec(),
            sampler,
        });
        self.add_queued(owner, new_bytes);
        Ok(())
    }

    /// Replaces the full pixels (and optionally dimensions) of `owner`'s live dynamic texture `id`.
    pub fn update(
        &mut self,
        owner: Option<&str>,
        id: &Identifier,
        size: [u32; 2],
        rgba: &[u8],
    ) -> Result<(), DynamicTextureError> {
        let owner = owned(owner, id)?;
        let name = id.to_string();
        let entry = match self.entries.get(&name) {
            None => return Err(DynamicTextureError::Unknown),
            Some(entry) if entry.owner.as_ref() != owner => {
                return Err(DynamicTextureError::NotOwned);
            }
            Some(entry) => entry,
        };
        let handle = entry.handle;
        let old_size = entry.size;
        self.check_size(size, rgba.len())?;
        let old_bytes = pixel_bytes(old_size);
        let new_bytes = pixel_bytes(size);
        let (_, live_bytes) = self.live_usage(owner);
        let queued_here = self.queued_for_handle(handle);
        if live_bytes - old_bytes + new_bytes > self.mod_bytes
            || self.queued(owner) - queued_here + new_bytes > self.mod_bytes
        {
            return Err(DynamicTextureError::OverBudget);
        }
        let entry = self.entries.get_mut(&name).expect("entry checked above");
        entry.size = size;
        entry.cutout_skin = cutout_skin(size, entry.nearest, rgba);
        self.rewrite_full_update(handle, size, rgba.to_vec());
        self.sub_queued(owner, queued_here);
        self.add_queued(owner, new_bytes);
        Ok(())
    }

    /// Drops every pending pixel command for `handle` and queues the newest full pixels: rewriting
    /// an existing Create in place keeps its sampler, an existing Update in place supersedes it,
    /// otherwise a fresh Update is pushed. Region updates are always superseded.
    fn rewrite_full_update(&mut self, handle: u32, size: [u32; 2], pixels: Vec<u8>) {
        let mut pixels = Some(pixels);
        self.pending.retain_mut(|command| {
            if command_handle(command) != handle {
                return true;
            }
            match command {
                DynamicTextureCommand::Create {
                    size: s, pixels: p, ..
                } if pixels.is_some() => {
                    *s = size;
                    *p = pixels.take().expect("checked above");
                    true
                }
                DynamicTextureCommand::Update {
                    size: s, pixels: p, ..
                } if pixels.is_some() => {
                    *s = size;
                    *p = pixels.take().expect("checked above");
                    true
                }
                _ => false,
            }
        });
        if let Some(pixels) = pixels {
            self.pending.push(DynamicTextureCommand::Update {
                handle,
                size,
                pixels,
            });
        }
    }

    /// Updates a sub-rectangle `[origin, origin + size)` of `owner`'s live dynamic texture `id`.
    pub fn update_region(
        &mut self,
        owner: Option<&str>,
        id: &Identifier,
        origin: [u32; 2],
        size: [u32; 2],
        rgba: &[u8],
    ) -> Result<(), DynamicTextureError> {
        let owner = owned(owner, id)?;
        let name = id.to_string();
        let (handle, tex_size) = match self.entries.get(&name) {
            None => return Err(DynamicTextureError::Unknown),
            Some(entry) if entry.owner.as_ref() != owner => {
                return Err(DynamicTextureError::NotOwned);
            }
            Some(entry) => (entry.handle, entry.size),
        };
        check_pixel_len(size, rgba.len())?;
        let in_x = origin[0]
            .checked_add(size[0])
            .is_some_and(|end| end <= tex_size[0]);
        let in_y = origin[1]
            .checked_add(size[1])
            .is_some_and(|end| end <= tex_size[1]);
        if !in_x || !in_y {
            return Err(DynamicTextureError::OutOfBounds);
        }
        let region_bytes = pixel_bytes(size);
        if self.queued(owner) + region_bytes > self.mod_bytes {
            return Err(DynamicTextureError::OverBudget);
        }
        // A partial edit can introduce blending. Only a complete image
        // can prove the last translucent texel was removed.
        let entry = self.entries.get_mut(&name).expect("entry checked above");
        if size == tex_size {
            entry.cutout_skin = cutout_skin(size, entry.nearest, rgba);
        } else if entry.cutout_skin {
            entry.cutout_skin = cutout_alpha(rgba);
        }
        self.pending.push(DynamicTextureCommand::UpdateRegion {
            handle,
            origin,
            size,
            pixels: rgba.to_vec(),
        });
        self.add_queued(owner, region_bytes);
        Ok(())
    }

    /// Releases `owner`'s live dynamic texture `id` and queues GPU destruction.
    pub fn free(
        &mut self,
        owner: Option<&str>,
        id: &Identifier,
    ) -> Result<(), DynamicTextureError> {
        let owner = owned(owner, id)?;
        let name = id.to_string();
        match self.entries.get(&name) {
            None => return Err(DynamicTextureError::Unknown),
            Some(entry) if entry.owner.as_ref() != owner => {
                return Err(DynamicTextureError::NotOwned);
            }
            Some(_) => {}
        }
        let entry = self.entries.remove(&name).expect("entry checked above");
        let had_create = self.had_pending_create(entry.handle);
        let dropped = self.drop_queued_pixels(entry.handle);
        self.sub_queued(owner, dropped);
        if !had_create {
            self.pending.push(DynamicTextureCommand::Release {
                handle: entry.handle,
            });
        }
        Ok(())
    }

    /// Removes every pending pixel command for `handle` and returns their total pixel bytes. A
    /// dropped Create means the GPU texture was never made, so the caller skips the Release.
    fn drop_queued_pixels(&mut self, handle: u32) -> u64 {
        let mut bytes = 0u64;
        self.pending.retain(|command| {
            if command_handle(command) == handle
                && let Some(pixels) = pending_pixels(command)
            {
                bytes += pixels.len() as u64;
                return false;
            }
            true
        });
        bytes
    }

    /// Whether a pending Create for `handle` is still queued (the GPU texture was never made).
    fn had_pending_create(&self, handle: u32) -> bool {
        self.pending
            .iter()
            .any(|command| matches!(command, DynamicTextureCommand::Create { handle: h, .. } if *h == handle))
    }

    /// Releases every dynamic texture owned by `owner` (for example when a mod is unloaded).
    /// The shared command queue is filtered once for the whole retirement, so disabling a mod
    /// never rescans other mods' queued commands per retired handle.
    pub fn release_owner(&mut self, owner: &str) {
        let mut released = Vec::new();
        self.entries.retain(|_, entry| {
            if entry.owner.as_ref() == owner {
                released.push(entry.handle);
                false
            } else {
                true
            }
        });
        if released.is_empty() {
            return;
        }
        let released_set: HashSet<u32> = released.iter().copied().collect();
        let mut pending_creates = HashSet::new();
        let mut dropped = 0u64;
        self.pending.retain(|command| {
            let handle = command_handle(command);
            if !released_set.contains(&handle) {
                return true;
            }
            match pending_pixels(command) {
                Some(pixels) => {
                    if matches!(command, DynamicTextureCommand::Create { .. }) {
                        pending_creates.insert(handle);
                    }
                    dropped += pixels.len() as u64;
                    false
                }
                None => true,
            }
        });
        self.sub_queued(owner, dropped);
        for handle in released {
            if !pending_creates.contains(&handle) {
                self.pending.push(DynamicTextureCommand::Release { handle });
            }
        }
    }

    /// Remaining live room for `owner` under the per-mod budget: images and pixel bytes it may
    /// still create or grow into.
    pub fn budget(&self, owner: Option<&str>) -> Result<DynamicTextureBudget, DynamicTextureError> {
        let owner = owner.ok_or(DynamicTextureError::NotOwned)?;
        let (live_images, live_bytes) = self.live_usage(owner);
        Ok(mod_api::__private::built::dynamic_texture_budget(
            self.mod_images.saturating_sub(live_images),
            self.mod_bytes.saturating_sub(live_bytes),
        ))
    }
    fn alloc_handle(&mut self) -> u32 {
        let handle = self.next_handle;
        self.next_handle = self.next_handle.wrapping_add(1).max(1);
        handle
    }

    fn check_size(&self, [width, height]: [u32; 2], len: usize) -> Result<(), DynamicTextureError> {
        if width == 0 || height == 0 {
            return Err(DynamicTextureError::BadSize);
        }
        if width > self.max_side || height > self.max_side {
            return Err(DynamicTextureError::TooLarge);
        }
        check_pixel_len([width, height], len)
    }
}

fn sampler_slot(sampler: DynamicTextureSampler) -> usize {
    let filter = match sampler.filter {
        DynamicTextureFilter::Nearest => 0,
        DynamicTextureFilter::Linear => 1,
    };
    let address = match sampler.address {
        DynamicTextureAddress::Repeat => 0,
        DynamicTextureAddress::ClampToEdge => 2,
    };
    filter | address
}

/// Bytes of pixels a texture of `size` holds, four a pixel.
fn pixel_bytes([width, height]: [u32; 2]) -> u64 {
    u64::from(width) * u64::from(height) * 4
}

/// The handle a command targets (`Create`, `Update`, `UpdateRegion` and `Release` all carry one).
fn command_handle(command: &DynamicTextureCommand) -> u32 {
    match command {
        DynamicTextureCommand::Create { handle, .. }
        | DynamicTextureCommand::Update { handle, .. }
        | DynamicTextureCommand::UpdateRegion { handle, .. }
        | DynamicTextureCommand::Release { handle } => *handle,
    }
}

/// The pixels a command copies, if it carries any (`Release` copies none).
fn pending_pixels(command: &DynamicTextureCommand) -> Option<&Vec<u8>> {
    match command {
        DynamicTextureCommand::Create { pixels, .. }
        | DynamicTextureCommand::Update { pixels, .. }
        | DynamicTextureCommand::UpdateRegion { pixels, .. } => Some(pixels),
        DynamicTextureCommand::Release { .. } => None,
    }
}

fn check_pixel_len([width, height]: [u32; 2], len: usize) -> Result<(), DynamicTextureError> {
    if width == 0 || height == 0 {
        return Err(DynamicTextureError::BadSize);
    }
    let expected = u64::from(width)
        .checked_mul(u64::from(height))
        .and_then(|n| n.checked_mul(4));
    if expected != Some(len as u64) {
        return Err(DynamicTextureError::BadSize);
    }
    Ok(())
}

/// Whether `holds` holds `name` or the other form of its id (`ns:path` vs `ns:gui/sprites/path`).
fn clashes(name: &str, holds: impl Fn(&str) -> bool) -> bool {
    let plain = name.split_once(':').and_then(|(namespace, path)| {
        let path = path.strip_prefix("gui/sprites/")?;
        Some(format!("{namespace}:{path}"))
    });
    holds(name)
        || holds(atlas_key_of_gui_sprite(name).as_str())
        || plain.is_some_and(|plain| holds(plain.as_str()))
}

/// `owner`, when `id` is in a namespace `owner` owns (its own or its manifest's other
/// namespaces), never vanilla's `minecraft`.
fn owned<'a>(owner: Option<&'a str>, id: &Identifier) -> Result<&'a str, DynamicTextureError> {
    owner
        .filter(|owner| {
            id.namespace() != "minecraft"
                && mod_api::__private::owns_namespace(owner, id.namespace())
        })
        .ok_or(DynamicTextureError::NotOwned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use DynamicTextureError::*;

    fn id(text: &str) -> Identifier {
        Identifier::parse(text).unwrap()
    }

    fn pixels([w, h]: [u32; 2], rgba: [u8; 4]) -> Vec<u8> {
        rgba.repeat((w * h) as usize)
    }

    #[test]
    fn a_skin_leaves_the_unsorted_draw_when_a_pixel_needs_blending() {
        let mut textures = DynamicTextures::default();
        let name = id("a:skin");
        let solid = pixels([64, 64], [1, 2, 3, 255]);
        textures
            .create(&HudAtlas::boot(), Some("a"), &name, [64, 64], &solid)
            .unwrap();
        let (handle, _) = textures.lookup("a:skin").unwrap();
        assert_eq!(textures.player_skin("a:skin"), Some((handle, true)));
        textures
            .update_region(Some("a"), &name, [0, 0], [1, 1], &[1, 2, 3, 127])
            .unwrap();
        assert_eq!(textures.player_skin("a:skin"), Some((handle, false)));
        textures.update(Some("a"), &name, [64, 64], &solid).unwrap();
        assert_eq!(textures.player_skin("a:skin"), Some((handle, true)));
        textures.free(Some("a"), &name).unwrap();
        assert_eq!(textures.player_skin("a:skin"), None);
    }

    #[test]
    fn lifecycle_create_update_region_and_free_queue_in_order() {
        let atlas = HudAtlas::boot();
        let mut textures = DynamicTextures::default();
        let tex = id("a:screen/feed");
        let red = pixels([16, 16], [255, 0, 0, 255]);
        let green = pixels([4, 4], [0, 255, 0, 255]);
        let blue = pixels([32, 8], [0, 0, 255, 255]);

        textures
            .create(&atlas, Some("a"), &tex, [16, 16], &red)
            .unwrap();
        let (handle, size) = textures.lookup("a:screen/feed").unwrap();
        assert_eq!(size, [16, 16]);
        assert_eq!(
            textures.owned_handle(Some("a"), "a:screen/feed", [16, 16]),
            Some(handle)
        );
        assert_eq!(
            textures.owned_handle(Some("b"), "a:screen/feed", [16, 16]),
            None
        );

        // Drain between steps: each command applies in order on the renderer.
        assert_eq!(
            textures.take_commands(),
            vec![DynamicTextureCommand::Create {
                handle,
                size: [16, 16],
                pixels: red,
                sampler: DynamicTextureSampler::default(),
            }]
        );

        textures
            .update_region(Some("a"), &tex, [12, 12], [4, 4], &green)
            .unwrap();
        assert_eq!(
            textures.take_commands(),
            vec![DynamicTextureCommand::UpdateRegion {
                handle,
                origin: [12, 12],
                size: [4, 4],
                pixels: green,
            }]
        );

        textures.update(Some("a"), &tex, [32, 8], &blue).unwrap();
        assert_eq!(textures.lookup("a:screen/feed"), Some((handle, [32, 8])));
        assert_eq!(
            textures.take_commands(),
            vec![DynamicTextureCommand::Update {
                handle,
                size: [32, 8],
                pixels: blue,
            }]
        );

        textures.free(Some("a"), &tex).unwrap();
        assert_eq!(textures.lookup("a:screen/feed"), None);
        assert_eq!(
            textures.take_commands(),
            vec![DynamicTextureCommand::Release { handle }]
        );
    }

    #[test]
    fn create_with_sampler_queues_selected_filter_and_address() {
        let atlas = HudAtlas::boot();
        let mut textures = DynamicTextures::default();
        let sampler = DynamicTextureSampler::new(
            DynamicTextureFilter::Linear,
            DynamicTextureAddress::ClampToEdge,
        );
        let tex = id("a:smooth");
        let rgba = pixels([4, 4], [1, 2, 3, 255]);
        textures
            .create_with_sampler(&atlas, Some("a"), &tex, [4, 4], &rgba, sampler)
            .unwrap();
        assert_eq!(
            textures.take_commands(),
            vec![DynamicTextureCommand::Create {
                handle: 1,
                size: [4, 4],
                pixels: rgba,
                sampler,
            }]
        );
    }

    /// A `DynamicTextures` primed with a tiny per-owner budget so tests never allocate near the
    /// real 512 MiB. `images` live images and `bytes` pixel bytes.
    fn budgeted(images: u32, bytes: u64) -> DynamicTextures {
        DynamicTextures {
            mod_images: images,
            mod_bytes: bytes,
            ..Default::default()
        }
    }

    #[test]
    fn image_budget_refuses_next_create_and_recovers_on_free() {
        let atlas = HudAtlas::boot();
        let mut textures = budgeted(2, u64::MAX);
        let tile = pixels([4, 4], [1, 2, 3, 255]);
        for i in 0..2 {
            let name = id(&format!("a:tile/{i}"));
            textures
                .create(&atlas, Some("a"), &name, [4, 4], &tile)
                .unwrap();
        }
        assert_eq!(
            textures.budget(Some("a")),
            Ok(mod_api::__private::built::dynamic_texture_budget(
                0,
                u64::MAX - 128
            ))
        );
        let _ = textures.take_commands();

        // The refused create leaves no entry, no command, and its id free.
        let third = id("a:tile/2");
        assert_eq!(
            textures.create(&atlas, Some("a"), &third, [4, 4], &tile),
            Err(OverBudget)
        );
        assert_eq!(textures.lookup("a:tile/2"), None);
        assert!(textures.take_commands().is_empty());
        assert_eq!(
            textures.budget(Some("a")),
            Ok(mod_api::__private::built::dynamic_texture_budget(
                0,
                u64::MAX - 128
            ))
        );

        // Another owner is unaffected by `a`'s exhaustion.
        textures
            .create(&atlas, Some("b"), &id("b:own"), [4, 4], &tile)
            .unwrap();

        // Freeing one image lets the refused id succeed on retry.
        textures.free(Some("a"), &id("a:tile/0")).unwrap();
        assert_eq!(
            textures.budget(Some("a")),
            Ok(mod_api::__private::built::dynamic_texture_budget(
                1,
                u64::MAX - 64
            ))
        );
        textures
            .create(&atlas, Some("a"), &third, [4, 4], &tile)
            .unwrap();
    }

    #[test]
    fn byte_budget_refuses_at_create_and_reuses_id_for_smaller_texture() {
        let atlas = HudAtlas::boot();
        // 200 bytes fits one 4x4 image (64 live, 64 queued), not an 8x8 (256 either way).
        let mut textures = budgeted(u32::MAX, 200);
        let big = pixels([8, 8], [9; 4]);
        let small = pixels([4, 4], [3; 4]);
        let name = id("a:big");
        assert_eq!(
            textures.create(&atlas, Some("a"), &name, [8, 8], &big),
            Err(OverBudget)
        );
        assert_eq!(textures.lookup("a:big"), None);
        assert!(textures.take_commands().is_empty());
        assert_eq!(
            textures.budget(Some("a")),
            Ok(mod_api::__private::built::dynamic_texture_budget(
                u32::MAX,
                200
            ))
        );

        // The id is reusable for a texture that fits both the live and queued budgets.
        textures
            .create(&atlas, Some("a"), &name, [4, 4], &small)
            .unwrap();
        assert_eq!(
            textures.budget(Some("a")),
            Ok(mod_api::__private::built::dynamic_texture_budget(
                u32::MAX - 1,
                136
            ))
        );
    }

    #[test]
    fn budget_report_decreases_on_create_and_recovers_on_free_and_device_loss() {
        let atlas = HudAtlas::boot();
        let mut textures = budgeted(4, 4096);
        let tex = id("a:one");
        let square = pixels([8, 8], [1; 4]);
        assert_eq!(
            textures.budget(Some("a")),
            Ok(mod_api::__private::built::dynamic_texture_budget(4, 4096))
        );
        textures
            .create(&atlas, Some("a"), &tex, [8, 8], &square)
            .unwrap();
        assert_eq!(
            textures.budget(Some("a")),
            Ok(mod_api::__private::built::dynamic_texture_budget(
                3,
                4096 - 256
            ))
        );
        textures.free(Some("a"), &tex).unwrap();
        assert_eq!(
            textures.budget(Some("a")),
            Ok(mod_api::__private::built::dynamic_texture_budget(4, 4096))
        );

        textures
            .create(&atlas, Some("a"), &tex, [8, 8], &square)
            .unwrap();
        textures.on_device_lost();
        assert_eq!(
            textures.budget(Some("a")),
            Ok(mod_api::__private::built::dynamic_texture_budget(4, 4096))
        );
    }

    #[test]
    fn growing_update_past_byte_budget_is_refused_unchanged_and_shrink_frees_room() {
        let atlas = HudAtlas::boot();
        let mut textures = budgeted(u32::MAX, 200);
        let tex = id("a:cam");
        let small = pixels([4, 4], [1; 4]);
        let big = pixels([8, 8], [2; 4]);
        textures
            .create(&atlas, Some("a"), &tex, [4, 4], &small)
            .unwrap();
        let _ = textures.take_commands();
        let before = textures.budget(Some("a"));
        assert_eq!(
            before,
            Ok(mod_api::__private::built::dynamic_texture_budget(
                u32::MAX - 1,
                136
            ))
        );

        // 64 bytes live cannot grow to 256: refused, entry size and queue unchanged.
        assert_eq!(
            textures.update(Some("a"), &tex, [8, 8], &big),
            Err(OverBudget)
        );
        assert_eq!(textures.lookup("a:cam"), Some((1, [4, 4])));
        assert!(textures.take_commands().is_empty());
        assert_eq!(textures.budget(Some("a")), before);

        // A second 4x4 image leaves 72 bytes; shrinking cam to 2x2 frees 48 at once (120 left).
        textures
            .create(&atlas, Some("a"), &id("a:other"), [4, 4], &small)
            .unwrap();
        let _ = textures.take_commands();
        assert_eq!(
            textures.budget(Some("a")),
            Ok(mod_api::__private::built::dynamic_texture_budget(
                u32::MAX - 2,
                72
            ))
        );
        textures
            .update(Some("a"), &tex, [2, 2], &pixels([2, 2], [3; 4]))
            .unwrap();
        assert_eq!(
            textures.budget(Some("a")),
            Ok(mod_api::__private::built::dynamic_texture_budget(
                u32::MAX - 2,
                120
            ))
        );
    }

    #[test]
    fn create_free_loop_before_a_frame_does_not_grow_pending() {
        let atlas = HudAtlas::boot();
        let mut textures = budgeted(2, 4096);
        let tex = id("a:loop");
        let square = pixels([4, 4], [1; 4]);
        for _ in 0..5 {
            textures
                .create(&atlas, Some("a"), &tex, [4, 4], &square)
                .unwrap();
            textures.free(Some("a"), &tex).unwrap();
        }
        // The create was dropped with no Release because the GPU texture was never made.
        assert!(textures.take_commands().is_empty());
        assert_eq!(
            textures.budget(Some("a")),
            Ok(mod_api::__private::built::dynamic_texture_budget(2, 4096))
        );
    }

    #[test]
    fn repeated_full_updates_keep_only_newest_pixels_and_sampler() {
        let atlas = HudAtlas::boot();
        let mut textures = budgeted(2, 4096);
        let sampler = DynamicTextureSampler::new(
            DynamicTextureFilter::Linear,
            DynamicTextureAddress::ClampToEdge,
        );
        let tex = id("a:feed");
        let first = pixels([4, 4], [1; 4]);
        let second = pixels([8, 8], [2; 4]);
        let third = pixels([4, 8], [3; 4]);
        textures
            .create_with_sampler(&atlas, Some("a"), &tex, [4, 4], &first, sampler)
            .unwrap();

        // Two full updates before a drain mutate the Create in place and keep the sampler.
        textures.update(Some("a"), &tex, [8, 8], &second).unwrap();
        textures.update(Some("a"), &tex, [4, 8], &third).unwrap();
        assert_eq!(
            textures.take_commands(),
            vec![DynamicTextureCommand::Create {
                handle: 1,
                size: [4, 8],
                pixels: third.clone(),
                sampler,
            }]
        );

        // After the create is drained, two full updates queue a single Update with the newest
        // pixels, and a region queued before a full update is dropped by it.
        textures
            .update_region(Some("a"), &tex, [0, 0], [2, 2], &pixels([2, 2], [4; 4]))
            .unwrap();
        textures.update(Some("a"), &tex, [8, 8], &second).unwrap();
        textures.update(Some("a"), &tex, [4, 8], &third).unwrap();
        assert_eq!(
            textures.take_commands(),
            vec![DynamicTextureCommand::Update {
                handle: 1,
                size: [4, 8],
                pixels: third,
            }]
        );
    }

    #[test]
    fn region_update_past_queued_byte_budget_is_refused_unchanged() {
        let atlas = HudAtlas::boot();
        // The queued create's own pixels count toward the queued byte budget: 256 bytes queued
        // against a 300 byte budget leaves 44 bytes of queued room.
        let mut textures = budgeted(u32::MAX, 300);
        let tex = id("a:render");
        let big = pixels([8, 8], [1; 4]);
        textures
            .create(&atlas, Some("a"), &tex, [8, 8], &big)
            .unwrap();

        // A 4x4 region (64 bytes) would take queued bytes to 320, past the 300 budget: refused
        // with queued pixels unchanged.
        let queued_before = textures.pending.clone();
        assert_eq!(
            textures.update_region(Some("a"), &tex, [0, 0], [4, 4], &pixels([4, 4], [2; 4])),
            Err(OverBudget)
        );
        assert_eq!(textures.pending, queued_before);

        // A 2x2 region (16 bytes, queued 272) fits and succeeds.
        textures
            .update_region(Some("a"), &tex, [0, 0], [2, 2], &pixels([2, 2], [2; 4]))
            .unwrap();
    }

    #[test]
    fn free_after_drain_queues_release_and_release_owner_returns_room() {
        let atlas = HudAtlas::boot();
        let mut textures = budgeted(4, 4096);
        let tex = id("a:live");
        let square = pixels([4, 4], [1; 4]);
        textures
            .create(&atlas, Some("a"), &tex, [4, 4], &square)
            .unwrap();
        let (handle, _) = textures.lookup("a:live").unwrap();
        let _ = textures.take_commands();

        // The create already reached the renderer, so free still queues a Release.
        textures.free(Some("a"), &tex).unwrap();
        assert_eq!(
            textures.take_commands(),
            vec![DynamicTextureCommand::Release { handle }]
        );

        // release_owner drops queued copies for its handles and returns room.
        let b = id("b:held");
        textures
            .create(&atlas, Some("b"), &b, [8, 8], &pixels([8, 8], [2; 4]))
            .unwrap();
        assert_eq!(
            textures.budget(Some("b")),
            Ok(mod_api::__private::built::dynamic_texture_budget(
                3,
                4096 - 256
            ))
        );
        // The pending create is dropped with the owner, so no Release is left behind.
        textures.release_owner("b");
        assert!(textures.take_commands().is_empty());
        assert_eq!(
            textures.budget(Some("b")),
            Ok(mod_api::__private::built::dynamic_texture_budget(4, 4096))
        );
    }

    #[test]
    fn refusals_for_bounds_size_ownership_and_name_taken_leave_state_unchanged() {
        let mut atlas = HudAtlas::boot();
        atlas.sprites.insert(
            "a:gui/sprites/taken".into(),
            super::super::Rect {
                u0: 0.0,
                v0: 0.0,
                u1: 0.1,
                v1: 0.1,
                w: 8,
                h: 8,
            },
        );
        let mut textures = DynamicTextures::default();
        textures.set_max_side(64);

        let tex = id("a:cam");
        assert_eq!(
            textures.create(&atlas, None, &tex, [4, 4], &pixels([4, 4], [1; 4])),
            Err(NotOwned)
        );
        assert_eq!(
            textures.create(
                &atlas,
                Some("a"),
                &id("minecraft:cam"),
                [4, 4],
                &pixels([4, 4], [1; 4])
            ),
            Err(NotOwned)
        );
        assert_eq!(
            textures.create(&atlas, Some("a"), &tex, [0, 4], &[]),
            Err(BadSize)
        );
        assert_eq!(
            textures.create(&atlas, Some("a"), &tex, [4, 4], &[0; 12]),
            Err(BadSize)
        );
        assert_eq!(
            textures.create(&atlas, Some("a"), &tex, [65, 4], &pixels([65, 4], [1; 4])),
            Err(TooLarge)
        );
        assert_eq!(
            textures.create(
                &atlas,
                Some("a"),
                &id("a:taken"),
                [4, 4],
                &pixels([4, 4], [1; 4])
            ),
            Err(NameTaken)
        );
        assert!(textures.take_commands().is_empty());

        textures
            .create(&atlas, Some("a"), &tex, [8, 8], &pixels([8, 8], [1; 4]))
            .unwrap();
        let _ = textures.take_commands();

        assert_eq!(
            textures.update_region(Some("a"), &tex, [5, 0], [4, 4], &pixels([4, 4], [2; 4])),
            Err(OutOfBounds)
        );
        assert_eq!(
            textures.update_region(
                Some("a"),
                &tex,
                [u32::MAX, 0],
                [1, 1],
                &pixels([1, 1], [2; 4])
            ),
            Err(OutOfBounds)
        );
        assert_eq!(
            textures.update_region(Some("a"), &tex, [0, 0], [0, 4], &[]),
            Err(BadSize)
        );
        assert_eq!(
            textures.update_region(Some("b"), &tex, [0, 0], [2, 2], &pixels([2, 2], [2; 4])),
            Err(NotOwned)
        );
        assert_eq!(
            textures.update_region(
                Some("a"),
                &id("a:missing"),
                [0, 0],
                [2, 2],
                &pixels([2, 2], [2; 4])
            ),
            Err(Unknown)
        );
        assert!(textures.take_commands().is_empty());
    }

    /// `a:x` and `a:gui/sprites/x` are one id's two forms: a texture never takes one while a
    /// texture or a pack's sprite holds the other, in either order. Standalone textures are
    /// never named in the atlas, so a rebuilt atlas neither renames nor hides them.
    #[test]
    fn an_id_and_its_gui_sprites_form_clash() {
        let atlas = HudAtlas::boot();
        let mut textures = DynamicTextures::default();
        let square = pixels([4, 4], [7; 4]);
        let create = |textures: &mut DynamicTextures, atlas: &HudAtlas, name| {
            textures.create(atlas, Some("a"), &id(name), [4, 4], &square)
        };
        create(&mut textures, &atlas, "a:x").unwrap();
        assert_eq!(
            create(&mut textures, &atlas, "a:gui/sprites/x"),
            Err(NameTaken)
        );
        create(&mut textures, &atlas, "a:gui/sprites/y").unwrap();
        assert_eq!(create(&mut textures, &atlas, "a:y"), Err(NameTaken));
        let mut packed = HudAtlas::boot();
        packed
            .sprites
            .insert("a:gui/sprites/z".into(), packed.white);
        assert_eq!(create(&mut textures, &packed, "a:z"), Err(NameTaken));
    }

    #[test]
    fn textures_survive_atlas_reload_and_clear_on_owner_unload_or_device_loss() {
        let atlas = HudAtlas::boot();
        let mut textures = DynamicTextures::default();
        let a = id("a:one");
        let b = id("b:two");
        textures
            .create(&atlas, Some("a"), &a, [8, 8], &pixels([8, 8], [1; 4]))
            .unwrap();
        textures
            .create(&atlas, Some("b"), &b, [8, 8], &pixels([8, 8], [2; 4]))
            .unwrap();
        let (handle_a, _) = textures.lookup("a:one").unwrap();
        let (handle_b, _) = textures.lookup("b:two").unwrap();
        let _ = textures.take_commands();

        // A rebuilt HudAtlas does not drop or re-queue live standalone GPU textures.
        let _rebuilt_atlas = HudAtlas::boot();
        assert_eq!(textures.lookup("a:one"), Some((handle_a, [8, 8])));
        assert_eq!(textures.lookup("b:two"), Some((handle_b, [8, 8])));
        assert!(textures.take_commands().is_empty());

        textures.release_owner("a");
        assert_eq!(textures.lookup("a:one"), None);
        assert_eq!(textures.lookup("b:two"), Some((handle_b, [8, 8])));
        assert_eq!(
            textures.take_commands(),
            vec![DynamicTextureCommand::Release { handle: handle_a }]
        );

        textures.on_device_lost();
        assert_eq!(textures.lookup("b:two"), None);
        assert_eq!(
            textures.update(Some("b"), &b, [8, 8], &pixels([8, 8], [3; 4])),
            Err(Unknown)
        );
    }
}

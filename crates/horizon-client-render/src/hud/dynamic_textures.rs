//! Client mods' dynamic textures (`ClientRenderClientHost::create_dynamic_texture`,
//! `update_dynamic_texture`, `update_dynamic_texture_region`, `free_dynamic_texture`,
//! vanilla's `DynamicTexture` registered in the `TextureManager`).
//!
//! Each live dynamic texture owns a standalone `Rgba8Unorm` GPU texture (one mip, nearest
//! filtering, repeat addressing) keyed by id with no atlas slot or byte budget. Mutations are
//! validated on the client thread and queued as [`DynamicTextureCommand`]s; the renderer applies
//! them in FIFO order into a shared [`DynamicTextureGpuStore`] before drawing, so live GPU
//! textures survive resource reloads and renderer rebuilds on the same device until explicitly
//! released (or the owning mod is unloaded / device is lost).

use super::{HudAtlas, Rect, gui_sprite::atlas_key_of_gui_sprite};
use crate::gfx::upload::Uploads;
use mod_api::{DynamicTextureBudget, DynamicTextureError, Identifier};
use std::collections::{BTreeMap, HashMap};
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
    /// Allocate a standalone `Rgba8Unorm` GPU texture for `handle` and upload `pixels`.
    Create {
        handle: u32,
        size: [u32; 2],
        pixels: Vec<u8>,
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
}

/// Shared GPU-side store of standalone dynamic textures.
///
/// Held behind `Arc<Mutex<Self>>` so successive renderers on the same `wgpu::Device` (across
/// resource reloads or settings rebuilds) keep every live dynamic texture without re-uploading
/// from a CPU copy.
pub struct DynamicTextureGpuStore {
    textures: HashMap<u32, GpuDynamicTexture>,
    missing: Option<(wgpu::Texture, wgpu::TextureView)>,
    sampler: Option<wgpu::Sampler>,
    next_revision: u64,
}

impl Default for DynamicTextureGpuStore {
    fn default() -> Self {
        Self {
            textures: HashMap::new(),
            missing: None,
            sampler: None,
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
                } => {
                    if let Some(tex) =
                        self.create_gpu_texture(device, uploads, encoder, *size, pixels, max_dim)
                    {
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
                    } else if let Some(tex) =
                        self.create_gpu_texture(device, uploads, encoder, *size, pixels, max_dim)
                    {
                        self.textures.insert(*handle, tex);
                    } else {
                        self.textures.remove(handle);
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
        })
    }

    /// Returns the live texture view and its creation revision, or vanilla's 16x16 missing
    /// texture (revision 0) if `handle` was released or failed to allocate.
    pub fn view_and_revision(
        &mut self,
        device: &wgpu::Device,
        uploads: &mut Uploads,
        encoder: &mut wgpu::CommandEncoder,
        handle: u32,
    ) -> (wgpu::TextureView, u64) {
        if let Some(tex) = self.textures.get(&handle) {
            return (tex.view.clone(), tex.revision);
        }
        let view = self.missing_view(device, uploads, encoder).clone();
        (view, 0)
    }

    /// The nearest-filtered, repeating sampler shared by all dynamic textures.
    pub fn sampler(&mut self, device: &wgpu::Device) -> wgpu::Sampler {
        self.sampler
            .get_or_insert_with(|| {
                device.create_sampler(&wgpu::SamplerDescriptor {
                    label: Some("Dynamic texture sampler"),
                    address_mode_u: wgpu::AddressMode::Repeat,
                    address_mode_v: wgpu::AddressMode::Repeat,
                    address_mode_w: wgpu::AddressMode::Repeat,
                    mag_filter: wgpu::FilterMode::Nearest,
                    min_filter: wgpu::FilterMode::Nearest,
                    mipmap_filter: wgpu::MipmapFilterMode::Nearest,
                    ..Default::default()
                })
            })
            .clone()
    }

    /// Drops all GPU objects when the `wgpu::Device` is recreated.
    pub fn reset_for_device_loss(&mut self) {
        self.textures.clear();
        self.missing = None;
        self.sampler = None;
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
}

/// Client-thread table of live mod dynamic textures and their pending GPU commands.
pub struct DynamicTextures {
    entries: BTreeMap<String, Entry>,
    next_handle: u32,
    max_side: u32,
    pending: Vec<DynamicTextureCommand>,
    gpu: Arc<Mutex<DynamicTextureGpuStore>>,
}

impl Default for DynamicTextures {
    fn default() -> Self {
        Self {
            entries: BTreeMap::new(),
            next_handle: 1,
            max_side: DEFAULT_MAX_SIDE,
            pending: Vec::new(),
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

    /// Clears all live entries and queued commands after GPU device loss.
    pub fn on_device_lost(&mut self) {
        self.entries.clear();
        self.pending.clear();
        self.gpu.lock().unwrap().reset_for_device_loss();
    }

    /// Drains queued commands for the renderer to apply before drawing this frame.
    pub fn take_commands(&mut self) -> Vec<DynamicTextureCommand> {
        std::mem::take(&mut self.pending)
    }

    /// Looks up any live dynamic texture by its canonical id (no owner check on draw).
    pub fn lookup(&self, name: &str) -> Option<(u32, [u32; 2])> {
        let entry = self.entries.get(name)?;
        Some((entry.handle, entry.size))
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

    /// Creates a new standalone dynamic texture `id` owned by `owner` with initial `rgba` pixels.
    pub fn create(
        &mut self,
        atlas: &HudAtlas,
        owner: Option<&str>,
        id: &Identifier,
        size: [u32; 2],
        rgba: &[u8],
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
        let handle = self.alloc_handle();
        self.entries.insert(
            name,
            Entry {
                owner: owner.into(),
                handle,
                size,
            },
        );
        self.pending.push(DynamicTextureCommand::Create {
            handle,
            size,
            pixels: rgba.to_vec(),
        });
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
        self.check_size(size, rgba.len())?;
        self.entries
            .get_mut(&name)
            .expect("entry checked above")
            .size = size;
        self.pending.push(DynamicTextureCommand::Update {
            handle,
            size,
            pixels: rgba.to_vec(),
        });
        Ok(())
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
        self.pending.push(DynamicTextureCommand::UpdateRegion {
            handle,
            origin,
            size,
            pixels: rgba.to_vec(),
        });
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
        self.pending.push(DynamicTextureCommand::Release {
            handle: entry.handle,
        });
        Ok(())
    }

    /// Releases every dynamic texture owned by `owner` (for example when a mod is unloaded).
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
        for handle in released {
            self.pending.push(DynamicTextureCommand::Release { handle });
        }
    }

    /// Reports remaining budget: standalone GPU textures have no slot or byte cap.
    pub fn budget(&self, owner: Option<&str>) -> Result<DynamicTextureBudget, DynamicTextureError> {
        let _owner = owner.ok_or(DynamicTextureError::NotOwned)?;
        Ok(mod_api::__private::built::dynamic_texture_budget(
            u32::MAX,
            u64::MAX,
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

        textures
            .update_region(Some("a"), &tex, [12, 12], [4, 4], &green)
            .unwrap();
        textures.update(Some("a"), &tex, [32, 8], &blue).unwrap();
        assert_eq!(textures.lookup("a:screen/feed"), Some((handle, [32, 8])));
        textures.free(Some("a"), &tex).unwrap();
        assert_eq!(textures.lookup("a:screen/feed"), None);

        let commands = textures.take_commands();
        assert_eq!(
            commands,
            vec![
                DynamicTextureCommand::Create {
                    handle,
                    size: [16, 16],
                    pixels: red,
                },
                DynamicTextureCommand::UpdateRegion {
                    handle,
                    origin: [12, 12],
                    size: [4, 4],
                    pixels: green,
                },
                DynamicTextureCommand::Update {
                    handle,
                    size: [32, 8],
                    pixels: blue,
                },
                DynamicTextureCommand::Release { handle },
            ]
        );
    }

    #[test]
    fn no_slot_or_byte_budget_refuses_many_large_textures() {
        let atlas = HudAtlas::boot();
        let mut textures = DynamicTextures::default();
        let tile = pixels([64, 64], [1, 2, 3, 255]);
        for i in 0..300 {
            let name = id(&format!("a:tile/{i}"));
            textures
                .create(&atlas, Some("a"), &name, [64, 64], &tile)
                .unwrap();
        }
        assert_eq!(
            textures.budget(Some("a")),
            Ok(mod_api::__private::built::dynamic_texture_budget(
                u32::MAX,
                u64::MAX
            ))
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

//! Block sprite texture arrays, mipmap chain generation, sampler helpers, and `PreparedTextures`.

use super::*;

/// `max_texture_array_layers` of most GPUs. Mods add sprites past it into more
/// arrays (terrain.wgsl's `sprite`); a GPU with fewer layers per array gets a
/// smaller split ([`layer_split`]).
pub(crate) const SPRITE_SPLIT: u32 = 2048;
/// A smaller split from `HORIZON_SPRITE_SPLIT` (dev only: vanilla's sprites
/// drawn from several arrays must look the same).
pub(super) fn requested_split() -> Option<u32> {
    std::env::var("HORIZON_SPRITE_SPLIT")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|&n| (1..=SPRITE_SPLIT).contains(&n))
}
pub(super) fn adapter_requested_split(
    info: &wgpu::AdapterInfo,
    asked: Option<u32>,
    n: u32,
) -> Option<u32> {
    // Metal can fail on big mipmapped arrays (#8471): 512 layers each, more only for n > 8 x 512.
    asked.or((info.backend == wgpu::Backend::Metal).then(|| n.div_ceil(SPRITE_ARRAYS).max(512)))
}
/// The split the CPU mip chains are cut by before the adapter is known.
pub(crate) fn sprite_split() -> u32 {
    requested_split().unwrap_or(SPRITE_SPLIT)
}
/// [`layer_split_in`] for terrain.wgsl's first [`SPRITE_ARRAYS`] arrays.
pub(super) fn layer_split(
    max_layers: u32,
    gl: bool,
    requested: Option<u32>,
    layers: u32,
) -> std::result::Result<u32, String> {
    layer_split_in(max_layers, gl, requested, layers, SPRITE_ARRAYS)
}
/// The block sprite layers per texture array on an adapter that holds
/// `max_layers` layers per array: [`SPRITE_SPLIT`], `requested`
/// (`HORIZON_SPRITE_SPLIT`) or `max_layers`, whichever is smallest, with a full
/// array still fitting once [`array_layers`] pads it for OpenGL. Errors when
/// `layers` sprites need more than `arrays` arrays.
pub(super) fn layer_split_in(
    max_layers: u32,
    gl: bool,
    requested: Option<u32>,
    layers: u32,
    arrays: u32,
) -> std::result::Result<u32, String> {
    let mut split = requested.unwrap_or(SPRITE_SPLIT).min(max_layers).max(1);
    if split > 1 && array_layers(split, gl) > max_layers {
        split -= 1;
    }
    if layers > split * arrays {
        return Err(format!(
            "GPU supports {max_layers} texture layers per array; {layers} block textures need \
             more than the {arrays} arrays of {split} Horizon draws from"
        ));
    }
    Ok(split)
}
/// Sprite arrays terrain.wgsl binds (`sprites`, `sprites_1`...).
pub(crate) const SPRITE_ARRAYS: u32 = 8;
/// The arrays it binds instead when a pack's block textures need more than
/// [`SPRITE_ARRAYS`] and the GPU samples enough textures per stage
/// ([`MORE_ARRAYS_TEXTURES`]): `sprites_8`... at bindings from [`MORE_ARRAYS_BINDING`].
/// Shader packs and native mods' draws still see the first [`SPRITE_ARRAYS`].
pub(crate) const MORE_SPRITE_ARRAYS: u32 = 16;
/// The binding of `sprites_8`, past group 0's others.
pub(super) const MORE_ARRAYS_BINDING: u32 = 13;
/// Sampled textures per shader stage a GPU needs for [`MORE_SPRITE_ARRAYS`].
pub(super) const MORE_ARRAYS_TEXTURES: u32 = 32;
/// The arrays terrain.wgsl binds on this device: [`SPRITE_ARRAYS`], or
/// [`MORE_SPRITE_ARRAYS`] once [`device::check_layers`] found a pack that needs them.
pub(super) static BOUND_SPRITE_ARRAYS: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(SPRITE_ARRAYS);
pub(crate) fn bound_sprite_arrays() -> u32 {
    BOUND_SPRITE_ARRAYS.load(std::sync::atomic::Ordering::Relaxed)
}
/// The most sprite arrays terrain.wgsl binds on an adapter with `limits`: [`MORE_SPRITE_ARRAYS`]
/// where it samples [`MORE_ARRAYS_TEXTURES`] textures per stage, else [`SPRITE_ARRAYS`].
pub(crate) fn sprite_arrays_for(limits: &wgpu::Limits) -> u32 {
    if limits.max_sampled_textures_per_shader_stage >= MORE_ARRAYS_TEXTURES {
        MORE_SPRITE_ARRAYS
    } else {
        SPRITE_ARRAYS
    }
}
/// [`sprite_arrays_for`] the adapter the last renderer opened, set as it opens. Until one has
/// (a resource load that plans before the boot renderer is up), the arrays every GPU binds.
pub(super) static ADAPTER_SPRITE_ARRAYS: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(SPRITE_ARRAYS);
/// The most sprite arrays the opened adapter binds: what a resource load fits its block
/// textures into (`sprites::max_layers`), so an adapter that binds eight gets the missing
/// texture for the rest instead of a renderer it can't build.
pub(crate) fn adapter_sprite_arrays() -> u32 {
    ADAPTER_SPRITE_ARRAYS.load(std::sync::atomic::Ordering::Relaxed)
}
pub(super) fn note_adapter_sprite_arrays(limits: &wgpu::Limits) {
    ADAPTER_SPRITE_ARRAYS.store(
        sprite_arrays_for(limits),
        std::sync::atomic::Ordering::Relaxed,
    );
    let mut wait = ADAPTER_WAIT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    wait.noted = true;
    ADAPTER_NOTED.notify_all();
}
/// Whether a renderer is on its way ([`expect_adapter`]) and whether one has noted its
/// adapter ([`note_adapter_sprite_arrays`]).
pub(super) struct AdapterWait {
    pub(super) expected: bool,
    pub(super) noted: bool,
}
pub(super) static ADAPTER_WAIT: std::sync::Mutex<AdapterWait> =
    std::sync::Mutex::new(AdapterWait {
        expected: false,
        noted: false,
    });
pub(super) static ADAPTER_NOTED: std::sync::Condvar = std::sync::Condvar::new();
/// How long [`await_adapter`] waits for the renderer it expects: opening a device takes
/// seconds on some drivers, and a boot renderer that fails ends the game anyway.
pub(super) const ADAPTER_WAIT_LIMIT: std::time::Duration = std::time::Duration::from_secs(20);
/// A window renderer opens beside the resource load about to start (the loading screen's):
/// a load whose block textures don't fit the eight arrays every GPU binds waits for its
/// adapter ([`await_adapter`]) instead of giving textures up that sixteen arrays would hold
/// (#21509).
pub fn expect_adapter() {
    ADAPTER_WAIT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .expected = true;
}
/// Wait, at most [`ADAPTER_WAIT_LIMIT`], until the renderer [`expect_adapter`] announced has
/// noted its adapter's sprite arrays. Returns at once once one has, or when none is expected.
pub(crate) fn await_adapter() {
    let wait = ADAPTER_WAIT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !wait.expected || wait.noted {
        return;
    }
    let (mut wait, result) = ADAPTER_NOTED
        .wait_timeout_while(wait, ADAPTER_WAIT_LIMIT, |wait| !wait.noted)
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if result.timed_out() {
        // No renderer is coming: later loads must not each wait this out again.
        wait.expected = false;
        log::warn!(
            "Horizon: no renderer reported its GPU within {} s; block textures are planned \
             for the {SPRITE_ARRAYS} sprite arrays every GPU binds",
            ADAPTER_WAIT_LIMIT.as_secs()
        );
    }
}
/// [`BOUND_SPRITE_ARRAYS`] for a renderer being built; unless it is built (`kept`), the
/// count from before comes back, so a renderer kept after a failed replacement still
/// builds shaders for the arrays its layout binds.
pub(super) struct BoundArrays<'a> {
    pub(super) count: &'a std::sync::atomic::AtomicU32,
    pub(super) previous: u32,
    pub(super) kept: bool,
}
impl<'a> BoundArrays<'a> {
    pub(super) fn set(count: &'a std::sync::atomic::AtomicU32, arrays: u32) -> Self {
        let previous = count.swap(arrays, std::sync::atomic::Ordering::Relaxed);
        Self {
            count,
            previous,
            kept: false,
        }
    }
}
impl Drop for BoundArrays<'_> {
    fn drop(&mut self) {
        if !self.kept {
            self.count
                .store(self.previous, std::sync::atomic::Ordering::Relaxed);
        }
    }
}
/// The layers to give a square texture of `count` layers viewed as a 2D
/// array. wgpu's OpenGL backend picks a texture's target from its layer
/// count when it is created: one layer makes a 2D texture and a multiple of
/// six a cube map, neither of which can be viewed as an array.
pub(crate) fn array_layers(count: u32, gl: bool) -> u32 {
    match count {
        _ if !gl => count,
        0 | 1 => 2,
        n if n % 6 == 0 => n + 1,
        n => n,
    }
}
/// The views of terrain.wgsl's sprite arrays, the unused ones a 1-layer
/// stand-in.
pub(super) fn sprite_views(
    textures: &[wgpu::Texture],
    unused: &wgpu::TextureView,
    mips: Option<u32>,
    arrays: u32,
) -> Vec<wgpu::TextureView> {
    (0..arrays as usize)
        .map(|i| match textures.get(i) {
            Some(t) => t.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2Array),
                mip_level_count: mips,
                ..Default::default()
            }),
            None => unused.clone(),
        })
        .collect()
}
/// The block sprites sampled sharp, for native mods (`WorldDrawn::block_sprites`): nearest,
/// repeating, the nearest mip level.
pub(super) const SPRITE_NEAREST: wgpu::SamplerDescriptor<'static> = wgpu::SamplerDescriptor {
    label: Some("Block sprites (nearest)"),
    address_mode_u: wgpu::AddressMode::Repeat,
    address_mode_v: wgpu::AddressMode::Repeat,
    address_mode_w: wgpu::AddressMode::ClampToEdge,
    mag_filter: wgpu::FilterMode::Nearest,
    min_filter: wgpu::FilterMode::Nearest,
    mipmap_filter: wgpu::MipmapFilterMode::Nearest,
    lod_min_clamp: 0.0,
    lod_max_clamp: 32.0,
    compare: None,
    anisotropy_clamp: 1,
    border_color: None,
};
/// The terrain sprites' sampler: LevelRenderer.chunkLayerSampler's linear one (clamped to the
/// edge) in every Texture Filtering mode, with `anisotropy` samples when it is above 1 (wgpu
/// then needs a linear mipmap filter too).
pub(super) fn sprite_sampler_descriptor(anisotropy: u16) -> wgpu::SamplerDescriptor<'static> {
    wgpu::SamplerDescriptor {
        label: Some("Block sprites (filtered)"),
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Linear,
        anisotropy_clamp: anisotropy,
        ..Default::default()
    }
}

/// The anisotropy bit a classic pack's stitched atlas is padded for: vanilla's `Stitcher`
/// counts Max Anisotropy only with anisotropic filtering on (`pack_terrain_inputs`).
pub(super) fn pack_anisotropy_bit(filtering: u32, anisotropy: u16) -> u32 {
    if filtering == 2 {
        u32::from(anisotropy.max(1)).trailing_zeros()
    } else {
        0
    }
}
/// Whether a change of the anisotropy moves the padding of a classic pack's stitched atlas:
/// vanilla's `Stitcher` pads by `1 << mip << max(bit - 1, 0)`, so only 4x and 8x anisotropy
/// differ from no anisotropy, and a running pack whose atlas layout moves must be reloaded.
pub(super) fn pack_atlas_padding_changes(
    old_filtering: u32,
    old_anisotropy: u16,
    filtering: u32,
    anisotropy: u16,
) -> bool {
    pack_anisotropy_bit(old_filtering, old_anisotropy).saturating_sub(1)
        != pack_anisotropy_bit(filtering, anisotropy).saturating_sub(1)
}
/// Uniform `Globals::filtering` for `terrain.wgsl`: mode, sprite width, single-texel mip level
/// (or 0 when the views stop before one), and `log2(sprite_width)`.
pub(super) fn filtering_uniform(
    texture_filtering: u32,
    sprite_width: u32,
    mipmaps: u32,
) -> [f32; 4] {
    let size = sprite_width as f32;
    // The views' last level (`rebuild_terrain_group`), when a sprite is one texel
    // there: RGSS takes one tap from it on (terrain.wgsl's `rotated_grid`).
    let single = if sprite_width.checked_shr(mipmaps) == Some(1) {
        mipmaps as f32
    } else {
        0.0
    };
    [texture_filtering as f32, size, single, size.max(1.0).log2()]
}
/// terrain.wgsl's group 0.
pub(in crate::gfx) fn terrain_group(
    device: &wgpu::Device,
    label: &str,
    layout: &wgpu::BindGroupLayout,
    globals: &wgpu::Buffer,
    sprites: &[wgpu::TextureView],
    sprite_sampler: &wgpu::Sampler,
    lightmap: &wgpu::TextureView,
    lightmap_sampler: &wgpu::Sampler,
    emission_thresholds: &wgpu::TextureView,
) -> wgpu::BindGroup {
    let view = |binding, view| wgpu::BindGroupEntry {
        binding,
        resource: wgpu::BindingResource::TextureView(view),
    };
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: globals.as_entire_binding(),
            },
            view(1, &sprites[0]),
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(sprite_sampler),
            },
            view(3, lightmap),
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::Sampler(lightmap_sampler),
            },
            view(5, &sprites[1]),
            view(6, &sprites[2]),
            view(7, &sprites[3]),
            view(8, &sprites[4]),
            view(9, &sprites[5]),
            view(10, &sprites[6]),
            view(11, &sprites[7]),
            view(12, emission_thresholds),
        ]
        .into_iter()
        .chain(
            sprites
                .iter()
                .enumerate()
                .skip(SPRITE_ARRAYS as usize)
                .map(|(i, s)| view(MORE_ARRAYS_BINDING + i as u32 - SPRITE_ARRAYS, s)),
        )
        .collect::<Vec<_>>(),
    })
}
/// CPU texture uploads prepared by the resource worker. Consumed by renderer
/// construction so the temporary mip chains are released after GPU upload.
pub struct PreparedTextures {
    pub(super) sprites: Vec<(Vec<u8>, u32)>,
    /// The sprite layers per array `sprites` is cut by.
    pub(super) split: u32,
    /// Per block-sprite layer: whether any texel has alpha > 252.
    pub(super) sprite_has_opaque_alpha: Vec<bool>,
    pub(super) forcefield: (Vec<u8>, u32),
    /// The LabPBR maps' mip chains (normals, specular), their levels, layers and size.
    pub(super) pbr: Option<(Vec<u8>, Vec<u8>, u32, u32, u32)>,
    /// The HUD atlas's texture, when the GPU has it already ([`Self::with_atlas`]).
    pub(super) atlas: Option<wgpu::Texture>,
    /// The textures `sprites` and `pbr` became ([`Self::uploaded`]).
    pub(super) uploaded: Option<SpriteTextures>,
}
/// The block sprites' arrays, their mip levels, and each one's LabPBR maps (normals, specular).
pub(super) struct SpriteTextures {
    pub(super) sprites: Vec<wgpu::Texture>,
    pub(super) levels: u32,
    pub(super) pbr: Option<Vec<[wgpu::Texture; 2]>>,
}
/// A renderer's GPU, for uploads on another thread ([`PreparedTextures::uploaded`]).
pub struct Gpu {
    pub(super) adapter: wgpu::Adapter,
    pub(super) device: wgpu::Device,
    pub(super) queue: wgpu::Queue,
}
/// Every level of `layers` square RGBA layers of `size`, each the mean of four texels of the
/// one above, layer major: the LabPBR maps' mips (their channels are data, not colour).
pub(super) fn box_mip_chain(pixels: &[u8], size: u32, layers: u32) -> Vec<u8> {
    let layer_bytes = (size * size * 4) as usize;
    let mut out = Vec::new();
    for layer in pixels.chunks_exact(layer_bytes).take(layers as usize) {
        let mut level = layer.to_vec();
        let mut side = size as usize;
        out.extend_from_slice(&level);
        while side > 1 {
            let half = side / 2;
            let mut next = Vec::with_capacity(half * half * 4);
            for y in 0..half {
                for x in 0..half {
                    for c in 0..4 {
                        let at = |dx: usize, dy: usize| {
                            u32::from(level[((2 * y + dy) * side + 2 * x + dx) * 4 + c])
                        };
                        next.push(((at(0, 0) + at(1, 0) + at(0, 1) + at(1, 1) + 2) / 4) as u8);
                    }
                }
            }
            out.extend_from_slice(&next);
            level = next;
            side = half;
        }
    }
    out
}
impl PreparedTextures {
    pub fn new(
        pixels: &[u8],
        size: u32,
        layers: u32,
        settings: &[crate::mipmap::Settings],
        forcefield: (&[u8], u32),
    ) -> Self {
        Self::with_split(pixels, size, layers, settings, forcefield, sprite_split())
    }

    pub(super) fn with_split(
        pixels: &[u8],
        size: u32,
        layers: u32,
        settings: &[crate::mipmap::Settings],
        forcefield: (&[u8], u32),
        split: u32,
    ) -> Self {
        let layer_bytes = (size * size * 4) as usize;
        let sprites: Vec<_> = (0..layers.div_ceil(split).max(1))
            .map(|array| {
                let first = array * split;
                let count = layers.saturating_sub(first).clamp(1, split);
                let start = (first as usize * layer_bytes).min(pixels.len());
                mip_chain(&pixels[start..], size, settings, first, count)
            })
            .collect();
        // Scan the uploaded chains, not the base pixels: a mip level's alpha
        // can exceed the base level's (cutout strategies scale and bias alpha
        // towards coverage), and the OIT bounds shader samples those levels.
        // Each layer's slice of its array's chain holds every level's texels.
        let levels = size.trailing_zeros() + 1;
        let chain_bytes: usize = (0..levels).map(|l| layer_bytes >> (2 * l)).sum();
        let stride = split.max(1) as usize;
        let sprite_has_opaque_alpha = (0..layers as usize)
            .map(|layer| {
                let (array, within) = (layer / stride, layer % stride);
                sprites
                    .get(array)
                    .and_then(|(chain, _)| {
                        chain.get(within * chain_bytes..(within + 1) * chain_bytes)
                    })
                    .is_some_and(|slice| slice.as_chunks::<4>().0.iter().any(|p| p[3] > 252))
            })
            .collect();
        Self {
            sprites,
            split,
            sprite_has_opaque_alpha,
            forcefield: mip_chain(forcefield.0, forcefield.1, &[], 0, 1),
            pbr: None,
            atlas: None,
            uploaded: None,
        }
    }

    /// The block sprites' and LabPBR maps' textures of `size` and `layers`, unless
    /// [`Self::uploaded`] made them already.
    pub(super) fn sprite_textures(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        gl: bool,
        size: u32,
        layers: u32,
    ) -> SpriteTextures {
        if let Some(textures) = self.uploaded.take() {
            return textures;
        }
        let split = self.split;
        let mut mip_levels = 1;
        // Keep every colour layer's companion, split by the same device limit. Native
        // material stages read the first array; terrain packs stitch all of them.
        let pbr = self
            .pbr
            .take()
            .map(|(normals, specular, levels, map_layers, size)| {
                let layer_bytes = normals.len() / map_layers as usize;
                (0..map_layers.div_ceil(split))
                    .map(|array| {
                        let first = array * split;
                        let used = (map_layers - first).min(split);
                        let count = array_layers(used, gl);
                        [("LabPBR normals", &normals), ("LabPBR specular", &specular)].map(
                            |(label, data)| {
                                let start = first as usize * layer_bytes;
                                let mut data =
                                    data[start..start + used as usize * layer_bytes].to_vec();
                                data.resize(layer_bytes * count as usize, 0);
                                upload::create_texture_with_data(
                                    device,
                                    queue,
                                    &wgpu::TextureDescriptor {
                                        label: Some(label),
                                        size: wgpu::Extent3d {
                                            width: size,
                                            height: size,
                                            depth_or_array_layers: count,
                                        },
                                        mip_level_count: levels,
                                        sample_count: 1,
                                        dimension: wgpu::TextureDimension::D2,
                                        format: wgpu::TextureFormat::Rgba8Unorm,
                                        usage: wgpu::TextureUsages::TEXTURE_BINDING
                                            | wgpu::TextureUsages::COPY_SRC
                                            | wgpu::TextureUsages::COPY_DST,
                                        view_formats: &[],
                                        texture_binding_view_dimension: None,
                                    },
                                    &data,
                                )
                            },
                        )
                    })
                    .collect()
            });
        let sprites = std::mem::take(&mut self.sprites)
            .into_iter()
            .enumerate()
            .map(|(array, (mut mips, levels))| {
                let first = array as u32 * split;
                let used = layers.saturating_sub(first).clamp(1, split);
                let count = array_layers(used, gl);
                // The extra layers are empty.
                mips.resize(mips.len() / used as usize * count as usize, 0);
                mip_levels = levels;
                upload::create_texture_with_data(
                    device,
                    queue,
                    &wgpu::TextureDescriptor {
                        label: Some("Block sprites"),
                        size: wgpu::Extent3d {
                            width: size,
                            height: size,
                            depth_or_array_layers: count,
                        },
                        mip_level_count: levels,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        usage: wgpu::TextureUsages::TEXTURE_BINDING
                            | wgpu::TextureUsages::COPY_DST
                            // Shader packs' atlas copies them (pack_atlas.rs).
                            | wgpu::TextureUsages::COPY_SRC
                            | wgpu::TextureUsages::STORAGE_BINDING,
                        view_formats: &[],
                        texture_binding_view_dimension: None,
                    },
                    &mips,
                )
            })
            .collect();
        SpriteTextures {
            sprites,
            levels: mip_levels,
            pbr,
        }
    }
    /// Make the block sprites' textures on `gpu` now, for a renderer that takes over from the
    /// one it is of: on a thread beside a menu that keeps drawing (#27765). Left to that renderer
    /// on OpenGL, whose one context the menu's frames would wait for, and where the GPU can't
    /// hold `layers`.
    pub fn uploaded(self, gpu: &Gpu, size: u32, layers: u32) -> Self {
        let Ok((_, split)) = check_layers(&gpu.adapter, layers) else {
            return self;
        };
        if gpu.adapter.get_info().backend == wgpu::Backend::Gl {
            return self;
        }
        let mut prepared = self.resplit(layers, split);
        let textures = prepared.sprite_textures(&gpu.device, &gpu.queue, false, size, layers);
        prepared.uploaded = Some(textures);
        prepared
    }
    /// The atlas texture of a renderer that is going away, made from the same `HudAtlas`: the
    /// new renderer draws from it, and nothing is unpacked or uploaded again.
    pub fn with_atlas(mut self, atlas: Option<wgpu::Texture>) -> Self {
        self.atlas = atlas;
        self
    }
    /// Whether the renderer needs no pixels of the HUD atlas.
    pub fn has_atlas(&self) -> bool {
        self.atlas.is_some()
    }

    /// With the resource packs' LabPBR `normals` and `specular` maps (`layers` layers of
    /// `size`, as `RenderAssets` holds them; nothing when empty).
    pub fn with_pbr(mut self, normals: &[u8], specular: &[u8], size: u32, layers: u32) -> Self {
        if !normals.is_empty() {
            self.pbr = Some((
                box_mip_chain(normals, size, layers),
                box_mip_chain(specular, size, layers),
                size.trailing_zeros() + 1,
                layers,
                size,
            ));
        }
        self
    }

    /// The same mip chains cut by `split` layers per array: chains made before
    /// the adapter was known, for a GPU with fewer layers per array.
    pub(super) fn resplit(mut self, layers: u32, split: u32) -> Self {
        if self.split == split || layers <= split.min(self.split) {
            self.split = split;
            return self;
        }
        let levels = self.sprites[0].1;
        let all: Vec<u8> = self
            .sprites
            .drain(..)
            .flat_map(|(bytes, _)| bytes)
            .collect();
        // Every layer's mip levels are contiguous (layer major).
        let layer_bytes = all.len() / layers as usize;
        self.sprites = all
            .chunks(layer_bytes * split as usize)
            .map(|chunk| (chunk.to_vec(), levels))
            .collect();
        self.split = split;
        self
    }
}

pub(super) fn mip_chain(
    pixels: &[u8],
    size: u32,
    settings: &[crate::mipmap::Settings],
    first: u32,
    layers: u32,
) -> (Vec<u8>, u32) {
    let levels = size.trailing_zeros() + 1;
    let layer_bytes = (size * size * 4) as usize;
    // Exactly the chain's size: cached animation frames count their capacity.
    let chain_bytes: usize = (0..levels).map(|l| layer_bytes >> (2 * l)).sum();
    let mut out = vec![0u8; chain_bytes * layers as usize];
    // Every layer makes its own mips from its own pixels, and a pack's array holds
    // thousands of them: the layers run on every thread, in chunks so a worker
    // takes one chunk at a time. Each chunk writes straight into its slice of
    // `out`, so no chunk chain is built only to be copied into it; the chunks
    // are layer major by construction.
    if !out.is_empty() {
        const LAYERS_PER_CHUNK: u32 = 16;
        let queue = std::sync::Mutex::new(
            out.chunks_mut(chain_bytes * LAYERS_PER_CHUNK as usize)
                .enumerate()
                .map(|(chunk, slice)| (chunk as u32 * LAYERS_PER_CHUNK, slice))
                .collect::<Vec<_>>(),
        );
        let process = |start: u32, slice: &mut [u8]| {
            mip_chain_layers(
                &pixels[start as usize * layer_bytes..],
                size,
                settings,
                first + start,
                (layers - start).min(LAYERS_PER_CHUNK),
                levels - 1,
                layer_bytes,
                chain_bytes,
                slice,
            );
        };
        let threads =
            horizon_threads::worker_count().min(layers.div_ceil(LAYERS_PER_CHUNK) as usize);
        if threads <= 1 {
            let queue = queue
                .into_inner()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for (start, slice) in queue {
                process(start, slice);
            }
        } else {
            std::thread::scope(|scope| {
                for _ in 0..threads {
                    scope.spawn(|| {
                        loop {
                            let next = queue
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .pop();
                            let Some((start, slice)) = next else {
                                break;
                            };
                            process(start, slice);
                        }
                    });
                }
            });
        }
    }
    debug_assert_eq!(out.len(), chain_bytes * layers as usize);
    (out, levels)
}

/// The mip chain of `layers` layers from `pixels` that start at layer `first`,
/// written into `out` (exactly `chain_bytes` per layer): each layer's base
/// level followed by its reductions, layer major.
pub(super) fn mip_chain_layers(
    pixels: &[u8],
    size: u32,
    settings: &[crate::mipmap::Settings],
    first: u32,
    layers: u32,
    levels: u32,
    layer_bytes: usize,
    chain_bytes: usize,
    out: &mut [u8],
) {
    for layer in 0..layers as usize {
        let src = &pixels[layer * layer_bytes..(layer + 1) * layer_bytes];
        let s = settings
            .get(first as usize + layer)
            .copied()
            .unwrap_or_default();
        let has_transparent = s.has_transparent || src.as_chunks::<4>().0.iter().any(|p| p[3] == 0);
        let settings = crate::mipmap::Settings {
            has_transparent,
            ..s
        };
        let dst = &mut out[layer * chain_bytes..(layer + 1) * chain_bytes];
        if crate::mipmap::generate_mean_into(src, size, levels, settings, dst) {
            continue;
        }
        let base = crate::mipmap::Image {
            width: size,
            height: size,
            pixels: src.as_chunks::<4>().0.to_vec(),
        };
        let mut cursor = 0;
        for image in crate::mipmap::generate(base, levels, settings) {
            for px in &image.pixels {
                dst[cursor..cursor + 4].copy_from_slice(px);
                cursor += 4;
            }
        }
        debug_assert_eq!(cursor, dst.len());
    }
}

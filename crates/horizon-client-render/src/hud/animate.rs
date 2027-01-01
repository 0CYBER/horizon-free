//! The GUI/items/entities shared atlas's animated sprites, frame by frame
//! (vanilla's or a Polytone `mode`'s).
//!
//! When the shared atlas has `STORAGE_BINDING` and the device supports compute
//! shaders, every animated sprite's frames (at its atlas rectangle's size) are
//! uploaded once into GPU storage buffers. Each tick that changes sprites
//! writes a 28-byte job per changed sprite and dispatches `hud/animate.wgsl`
//! grouped by sprite size bucket, avoiding per-tick CPU resampling, blending,
//! heap allocations, and per-sprite texture staging copies.
//!
//! Once those frames would exceed an aggregate budget, a sprite keeps only the
//! two frames it shows on the GPU ([`Frames::Pair`]): a frame is uploaded when
//! the sprite reaches it, and the ticks that only blend upload nothing.
//!
//! Without compute shaders, or for any sprite that exceeds the storage buffer
//! limit, the same integer mix runs on the CPU using reused scratch buffers and
//! zero-copy frame borrows.

use crate::sprites::SpriteAnimation;

/// Bytes of `hud/animate.wgsl`'s `Job` (`[x, y, width, height, current, next, millis]`).
const JOB_BYTES: usize = 28;
/// `hud/animate.wgsl`'s workgroup edge.
const WORKGROUP: u32 = 8;
/// Budget for the sprites with every frame on the GPU; the ones past it keep a pair there.
const MAX_HOST_FRAME_BYTES: u64 = 64 * 1024 * 1024;

/// Reused CPU scratch buffers for `HudRenderer::animate` fallback uploads.
#[derive(Default)]
pub(crate) struct AnimateScratch {
    current: Vec<u8>,
    next: Vec<u8>,
    blended: Vec<u8>,
    padded: Vec<u8>,
}

/// A sprite's atlas rectangle, its animation, and the frames and blend shown.
type Entry = (super::Rect, SpriteAnimation, (usize, usize, u32));

/// Where a sprite's frames are, as word offsets into its group's frame buffer.
enum Frames {
    /// Every frame, uploaded once.
    All(Vec<u32>),
    /// The two frames being shown, in `HudGpuAnimator::pairs[buffer]`.
    Pair {
        buffer: usize,
        offsets: [u32; 2],
        /// The frame each half holds, `usize::MAX` before its first.
        held: [usize; 2],
    },
}

/// The half of a pair for `frame`, and whether it still has to be uploaded there.
/// `keep` is the other frame this tick shows: its half stays.
fn pair_slot(held: &mut [usize; 2], frame: usize, keep: usize) -> (usize, bool) {
    if let Some(slot) = held.iter().position(|&f| f == frame) {
        return (slot, false);
    }
    let slot = usize::from(held[0] == keep);
    held[slot] = frame;
    (slot, true)
}

struct GpuSprite {
    /// Index into `HudRenderer::sprite_animations`.
    sprite_index: usize,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    frames: Frames,
    group: usize,
}

/// Jobs of one size bucket, dispatched together: one job per z of the workgroup grid.
pub(super) struct GpuGroup {
    offset: u64,
    bind_group: wgpu::BindGroup,
    jobs: Vec<u8>,
    max_w: u32,
    max_h: u32,
}

impl GpuGroup {
    pub(super) fn new(offset: u64, bind_group: wgpu::BindGroup, bytes: usize) -> Self {
        Self {
            offset,
            bind_group,
            jobs: Vec::with_capacity(bytes),
            max_w: 0,
            max_h: 0,
        }
    }

    pub(super) fn push(&mut self, job: &[u32], width: u32, height: u32) {
        self.max_w = self.max_w.max(width);
        self.max_h = self.max_h.max(height);
        for word in job {
            self.jobs.extend_from_slice(&word.to_le_bytes());
        }
    }
}

/// Uploads the groups' jobs, runs them in one pass and empties the groups.
pub(super) fn dispatch(
    uploads: &mut crate::gfx::upload::Uploads,
    encoder: &mut wgpu::CommandEncoder,
    label: &str,
    pipeline: &wgpu::ComputePipeline,
    jobs: &wgpu::Buffer,
    job_bytes: usize,
    groups: &mut [GpuGroup],
) {
    if groups.iter().all(|group| group.jobs.is_empty()) {
        return;
    }
    for group in &*groups {
        uploads.buffer(encoder, jobs, group.offset, &group.jobs);
    }
    let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
        label: Some(label),
        timestamp_writes: None,
    });
    pass.set_pipeline(pipeline);
    for group in groups {
        let count = (group.jobs.len() / job_bytes) as u32;
        if count == 0 {
            continue;
        }
        pass.set_bind_group(0, &group.bind_group, &[]);
        pass.dispatch_workgroups(
            group.max_w.div_ceil(WORKGROUP),
            group.max_h.div_ceil(WORKGROUP),
            count,
        );
        group.jobs.clear();
        group.max_w = 0;
        group.max_h = 0;
    }
}

/// The groups' offsets into one job buffer, and the buffer's size.
pub(super) fn job_offsets(
    counts: &[usize],
    job_bytes: usize,
    limits: &wgpu::Limits,
) -> (Vec<u64>, u64) {
    let align = u64::from(limits.min_storage_buffer_offset_alignment);
    let mut total = 0u64;
    let offsets = counts
        .iter()
        .map(|&count| {
            let offset = total;
            total = (total + (count * job_bytes) as u64).next_multiple_of(align);
            offset
        })
        .collect();
    (offsets, total.max(align))
}

/// The group of `key` with room for one more job, made when there is none.
pub(super) fn group_of<K: PartialEq>(
    keys: &mut Vec<K>,
    counts: &mut Vec<usize>,
    key: K,
    limits: &wgpu::Limits,
) -> usize {
    let most = limits.max_compute_workgroups_per_dimension.max(1) as usize;
    let group = keys
        .iter()
        .zip(&*counts)
        .position(|(k, &count)| *k == key && count < most)
        .unwrap_or_else(|| {
            keys.push(key);
            counts.push(0);
            keys.len() - 1
        });
    counts[group] += 1;
    group
}

pub(crate) struct HudGpuAnimator {
    sprites: Vec<GpuSprite>,
    /// Indices into `HudRenderer::sprite_animations` that could not fit on GPU
    /// and therefore animate via the CPU fallback.
    cpu_fallback: Vec<usize>,
    /// The frame buffers of the [`Frames::Pair`] sprites.
    pairs: Vec<wgpu::Buffer>,
    scratch: Vec<u8>,
    groups: Vec<GpuGroup>,
    jobs: wgpu::Buffer,
    pipeline: wgpu::ComputePipeline,
}

/// Bucket sprites by their longer side so a single large animated texture does
/// not force tiny 16x16 sprites to dispatch on a huge workgroup grid.
pub(super) fn size_bucket(width: u32, height: u32) -> u8 {
    match width.max(height) {
        0..=16 => 0,
        17..=32 => 1,
        33..=64 => 2,
        65..=128 => 3,
        129..=256 => 4,
        _ => 5,
    }
}

/// `source`'s `main`, or `None` (logged) when the device refuses it.
pub(super) fn pipeline(
    device: &wgpu::Device,
    label: &str,
    source: &'static str,
) -> Option<(wgpu::ComputePipeline, wgpu::BindGroupLayout)> {
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some(label),
        layout: None,
        module: &module,
        entry_point: Some("main"),
        compilation_options: Default::default(),
        cache: None,
    });
    let layout = pipeline.get_bind_group_layout(0);
    let internal = pollster::block_on(internal.pop());
    match internal.or(pollster::block_on(validation.pop())) {
        None => Some((pipeline, layout)),
        Some(e) => {
            log::warn!("Horizon renderer: {label} are not drawn in a compute pass ({e})");
            None
        }
    }
}

impl HudGpuAnimator {
    pub(crate) fn new(
        device: &wgpu::Device,
        atlas: &wgpu::Texture,
        sprite_animations: &[Entry],
    ) -> Option<Self> {
        Self::with_budget(device, atlas, sprite_animations, MAX_HOST_FRAME_BYTES)
    }

    fn with_budget(
        device: &wgpu::Device,
        atlas: &wgpu::Texture,
        sprite_animations: &[Entry],
        budget: u64,
    ) -> Option<Self> {
        if sprite_animations.is_empty()
            || !atlas.usage().contains(wgpu::TextureUsages::STORAGE_BINDING)
            || atlas.format() != wgpu::TextureFormat::Rgba8Unorm
        {
            return None;
        }
        let limits = device.limits();
        if limits.max_storage_textures_per_shader_stage < 1
            || limits.max_storage_buffers_per_shader_stage < 2
        {
            return None;
        }
        let (pipeline, layout) =
            pipeline(device, "Animated HUD sprites", include_str!("animate.wgsl"))?;
        let limit = limits
            .max_storage_buffer_binding_size
            .min(limits.max_buffer_size)
            .min(u64::from(u32::MAX) * 4);

        let atlas_w = atlas.width();
        let atlas_h = atlas.height();
        let mut frame_buffers = vec![Vec::<u8>::new()];
        let mut host_frame_bytes = 0u64;
        // The sizes of the buffers of the sprites past the budget.
        let mut pair_buffers: Vec<u64> = Vec::new();
        // Each group key is `(pair, buffer index, size_bucket)`.
        let mut keys: Vec<(bool, usize, u8)> = Vec::new();
        let mut counts: Vec<usize> = Vec::new();
        let mut sprites = Vec::with_capacity(sprite_animations.len());
        let mut cpu_fallback = Vec::new();
        let mut scratch = Vec::new();

        for (sprite_index, (rect, animation, _)) in sprite_animations.iter().enumerate() {
            let (w, h) = rect.texels((atlas_w, atlas_h));
            let x = (rect.u0 * atlas_w as f32).round() as u32;
            let y = (rect.v0 * atlas_h as f32).round() as u32;
            let frame_count = animation.frame_count();
            let Some(frame_bytes) = u64::from(w)
                .checked_mul(u64::from(h))
                .and_then(|texels| texels.checked_mul(4))
            else {
                cpu_fallback.push(sprite_index);
                continue;
            };
            if w == 0
                || h == 0
                || x.saturating_add(w) > atlas_w
                || y.saturating_add(h) > atlas_h
                || frame_count == 0
            {
                cpu_fallback.push(sprite_index);
                continue;
            }
            let mut offsets = Vec::new();
            // Every frame, while the budget and the host's memory have room for them.
            let whole = frame_bytes
                .checked_mul(frame_count as u64)
                .filter(|&total| total <= limit && host_frame_bytes.saturating_add(total) <= budget)
                .filter(|&total| {
                    let used = frame_buffers.last().map_or(0, Vec::len) as u64;
                    if used + total > limit {
                        frame_buffers.push(Vec::new());
                    }
                    let data = frame_buffers.last_mut().expect("starts with one");
                    offsets.try_reserve_exact(frame_count).is_ok()
                        && data.try_reserve(total as usize).is_ok()
                });
            let (frames, key) = if let Some(total) = whole {
                let buffer = frame_buffers.len() - 1;
                let data = &mut frame_buffers[buffer];
                for frame in 0..frame_count {
                    let offset = (data.len() / 4) as u32;
                    let pixels = animation.frame_pixels(frame, w, h, &mut scratch);
                    debug_assert_eq!(pixels.len() as u64, frame_bytes);
                    data.extend_from_slice(pixels);
                    offsets.push(offset);
                }
                host_frame_bytes += total;
                (Frames::All(offsets), (false, buffer, size_bucket(w, h)))
            } else if let Some(pair) = frame_bytes.checked_mul(2).filter(|&pair| pair <= limit) {
                if pair_buffers.last().is_none_or(|used| used + pair > limit) {
                    pair_buffers.push(0);
                }
                let buffer = pair_buffers.len() - 1;
                let start = pair_buffers[buffer];
                pair_buffers[buffer] += pair;
                let frames = Frames::Pair {
                    buffer,
                    offsets: [start, start + frame_bytes].map(|byte| (byte / 4) as u32),
                    held: [usize::MAX; 2],
                };
                (frames, (true, buffer, size_bucket(w, h)))
            } else {
                cpu_fallback.push(sprite_index);
                continue;
            };
            let group = group_of(&mut keys, &mut counts, key, &limits);
            sprites.push(GpuSprite {
                sprite_index,
                x,
                y,
                width: w,
                height: h,
                frames,
                group,
            });
        }

        if sprites.is_empty() {
            return None;
        }

        // A card too full for these leaves the sprites to the CPU.
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        // A buffer stays empty when no sprite fitted in it: no group reads that one.
        let gpu_frames = frame_buffers
            .iter()
            .map(|data| {
                let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Animated HUD sprite frames"),
                    size: data.len().max(4) as u64,
                    usage: wgpu::BufferUsages::STORAGE,
                    mapped_at_creation: true,
                });
                // Not `create_buffer_init`: it panics when the allocation fails.
                let mut mapped = buffer.get_mapped_range_mut(..).ok()?;
                mapped.slice(..data.len()).copy_from_slice(data);
                drop(mapped);
                buffer.unmap();
                Some(buffer)
            })
            .collect::<Option<Vec<_>>>()?;
        let pairs: Vec<_> = pair_buffers
            .iter()
            .map(|&size| {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Animated HUD sprite frame pairs"),
                    size,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })
            })
            .collect();

        let (offsets, total) = job_offsets(&counts, JOB_BYTES, &limits);
        let jobs = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Animated HUD sprite jobs"),
            size: total,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let atlas_view = atlas.create_view(&wgpu::TextureViewDescriptor {
            label: Some("Animated HUD atlas"),
            dimension: Some(wgpu::TextureViewDimension::D2),
            base_mip_level: 0,
            mip_level_count: Some(1),
            ..Default::default()
        });
        let groups = keys
            .iter()
            .zip(&counts)
            .zip(offsets)
            .map(|((&(pair, buffer, _), &count), offset)| {
                let frames = if pair { &pairs } else { &gpu_frames };
                let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Animated HUD sprites"),
                    layout: &layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: frames[buffer].as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                buffer: &jobs,
                                offset,
                                size: wgpu::BufferSize::new((count * JOB_BYTES) as u64),
                            }),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(&atlas_view),
                        },
                    ],
                });
                GpuGroup::new(offset, bind_group, count * JOB_BYTES)
            })
            .collect();

        let memory = pollster::block_on(memory.pop());
        if let Some(e) = memory.or(pollster::block_on(validation.pop())) {
            log::warn!("Horizon renderer: animated HUD sprites drawn on the CPU ({e})");
            return None;
        }

        Some(Self {
            sprites,
            cpu_fallback,
            pairs,
            scratch,
            groups,
            jobs,
            pipeline,
        })
    }

    /// Draws the sprites `tick` changed, and flags them in `changed`.
    fn record(
        &mut self,
        uploads: &mut crate::gfx::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        entries: &mut [Entry],
        tick: u64,
        inputs: Option<&horizon_assets::animation::ModeInputs>,
        changed: &mut [bool],
    ) -> usize {
        let mut gpu_jobs = 0usize;
        for sprite in &mut self.sprites {
            let (_, animation, previous) = &mut entries[sprite.sprite_index];
            let blend = animation.blend_with(tick, inputs);
            let state = (blend.frame, blend.next, blend.millis);
            if state == *previous {
                continue;
            }
            let (width, height) = (sprite.width, sprite.height);
            let [current, next] = match &mut sprite.frames {
                Frames::All(offsets) => [offsets[blend.frame], offsets[blend.next]],
                Frames::Pair {
                    buffer,
                    offsets,
                    held,
                } => {
                    // After `forget_pictures`: the uploads went with the discarded encoder.
                    if previous.0 == usize::MAX {
                        *held = [usize::MAX; 2];
                    }
                    let shown = [(blend.frame, blend.next), (blend.next, blend.frame)];
                    shown.map(|(frame, keep)| {
                        let (slot, missing) = pair_slot(held, frame, keep);
                        if missing {
                            uploads.buffer(
                                encoder,
                                &self.pairs[*buffer],
                                u64::from(offsets[slot]) * 4,
                                animation.frame_pixels(frame, width, height, &mut self.scratch),
                            );
                        }
                        offsets[slot]
                    })
                }
            };
            *previous = state;
            changed[sprite.sprite_index] = true;
            self.groups[sprite.group].push(
                &[
                    sprite.x,
                    sprite.y,
                    width,
                    height,
                    current,
                    next,
                    blend.millis,
                ],
                width,
                height,
            );
            gpu_jobs += 1;
        }
        dispatch(
            uploads,
            encoder,
            "Animated HUD sprites",
            &self.pipeline,
            &self.jobs,
            JOB_BYTES,
            &mut self.groups,
        );
        gpu_jobs
    }
}

/// Blends `current` toward `next` by `millis` thousandths into `out`, reusing `out`'s allocation.
fn blend_into(current: &[u8], next: &[u8], millis: u32, out: &mut Vec<u8>) {
    out.clear();
    out.reserve(current.len());
    let inv = 1000 - millis;
    out.extend(
        current
            .iter()
            .zip(next)
            .map(|(&a, &b)| ((u32::from(a) * inv + u32::from(b) * millis + 500) / 1000) as u8),
    );
}

/// Uploads one changed sprite to `texture` using reused `scratch` buffers (zero steady-state
/// heap allocations).
fn upload_cpu_sprite(
    uploads: &mut crate::gfx::upload::Uploads,
    encoder: &mut wgpu::CommandEncoder,
    texture: &wgpu::Texture,
    (rect, padding): (super::Rect, u32),
    animation: &SpriteAnimation,
    blend: crate::sprites::FrameBlend,
    scratch: &mut AnimateScratch,
) {
    let (w, h) = rect.texels((texture.width(), texture.height()));
    let pixels: &[u8] = if blend.millis == 0 {
        animation.frame_pixels(blend.frame, w, h, &mut scratch.current)
    } else {
        let current = animation.frame_pixels(blend.frame, w, h, &mut scratch.current);
        let next = animation.frame_pixels(blend.next, w, h, &mut scratch.next);
        blend_into(current, next, blend.millis, &mut scratch.blended);
        &scratch.blended
    };
    let (x, y) = (
        (rect.u0 * texture.width() as f32).round() as u32,
        (rect.v0 * texture.height() as f32).round() as u32,
    );
    let (width, height) = (w + 2 * padding, h + 2 * padding);
    let pixels = if padding == 0 {
        pixels
    } else {
        let stride = w as usize * 4;
        scratch.padded.resize((width * height * 4) as usize, 0);
        for (row, dst) in scratch
            .padded
            .chunks_exact_mut(width as usize * 4)
            .enumerate()
        {
            let src = row.saturating_sub(padding as usize).min(h as usize - 1) * stride;
            super::pack_sprites::pad_row(&pixels[src..src + stride], dst);
        }
        &scratch.padded
    };
    uploads.texture(
        encoder,
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d {
                x: x - padding,
                y: y - padding,
                z: 0,
            },
            aspect: wgpu::TextureAspect::All,
        },
        width,
        height,
        pixels,
    );
}

impl super::HudRenderer {
    /// Run after picture preparation, including on the atlas's first visible frame.
    pub(super) fn prepare_pack_sprite_animation(
        &mut self,
        uploads: &mut crate::gfx::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
    ) {
        if let Some(gui) = &mut self.pack_sprite_animation
            && let Some(picture) = self.pictures.get(&gui.picture_id)
            && let Some(clock) = gui.clock.as_ref()
        {
            let inputs = horizon_assets::animation::ModeInputs {
                day_time: clock.day_time,
                screen_time: clock.screen_time,
                weather: clock.weather,
                expression: &|_| None,
            };
            for sprite in &mut gui.sprites {
                let blend = sprite.animation.blend_with(clock.tick, Some(&inputs));
                let state = Some((blend.frame, blend.next, blend.millis));
                if sprite.previous != state {
                    upload_cpu_sprite(
                        uploads,
                        encoder,
                        &picture.texture,
                        (sprite.rect, super::pack_sprites::PADDING),
                        &sprite.animation,
                        blend,
                        &mut self.animate_scratch,
                    );
                    sprite.previous = state;
                }
            }
        }
    }

    /// Shows each animated sprite's frame: its mcmeta's, or what its Polytone `mode` picks.
    pub(crate) fn animate(
        &mut self,
        uploads: &mut crate::gfx::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        tick: u64,
        animator: &crate::gfx::animate::SpriteAnimator,
    ) {
        let inputs = animator.mode_inputs();
        if let Some(gui) = &mut self.pack_sprite_animation {
            gui.clock = Some(super::pack_sprites::Clock {
                tick,
                day_time: inputs.day_time,
                screen_time: inputs.screen_time,
                weather: inputs.weather,
            });
        }
        let inputs = Some(&inputs);
        self.changed_sprites.clear();
        self.changed_sprites
            .resize(self.sprite_animations.len(), false);
        let changed = &mut self.changed_sprites;
        let Some(texture) = &self.atlas_texture else {
            return;
        };

        if let Some(gpu) = &mut self.gpu_animator {
            gpu.record(
                uploads,
                encoder,
                &mut self.sprite_animations,
                tick,
                inputs,
                changed,
            );
            for &sprite_index in &gpu.cpu_fallback {
                let (rect, animation, previous) = &mut self.sprite_animations[sprite_index];
                let blend = animation.blend_with(tick, inputs);
                let state = (blend.frame, blend.next, blend.millis);
                if state == *previous {
                    continue;
                }
                upload_cpu_sprite(
                    uploads,
                    encoder,
                    texture,
                    (*rect, 0),
                    animation,
                    blend,
                    &mut self.animate_scratch,
                );
                *previous = state;
                changed[sprite_index] = true;
            }
        } else {
            for ((rect, animation, previous), changed) in
                self.sprite_animations.iter_mut().zip(changed)
            {
                // `SpriteContents.AnimationState`: the frame from the mcmeta's
                // list, blended into the next one by the sub-frame's thousandths
                // when the sprite interpolates; or what a Polytone `mode` picks.
                let blend = animation.blend_with(tick, inputs);
                let state = (blend.frame, blend.next, blend.millis);
                if state == *previous {
                    continue;
                }
                upload_cpu_sprite(
                    uploads,
                    encoder,
                    texture,
                    (*rect, 0),
                    animation,
                    blend,
                    &mut self.animate_scratch,
                );
                *previous = state;
                *changed = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blend_into_matches_vanilla_integer_mix_and_reuses_buffer() {
        let a = vec![0, 100, 200, 255, 17, 250, 1, 128];
        let b = vec![255, 200, 50, 0, 200, 10, 254, 128];
        let mut out = Vec::new();
        blend_into(&a, &b, 333, &mut out);
        let expected: Vec<u8> = a
            .iter()
            .zip(&b)
            .map(|(&a, &b)| ((u32::from(a) * 667 + u32::from(b) * 333 + 500) / 1000) as u8)
            .collect();
        assert_eq!(out, expected);

        let ptr = out.as_ptr();
        let cap = out.capacity();
        blend_into(&a, &b, 500, &mut out);
        assert_eq!(out.as_ptr(), ptr, "scratch buffer must not reallocate");
        assert_eq!(out.capacity(), cap);
    }

    #[test]
    fn frame_pixels_borrows_native_square_without_allocating_and_matches_resized_pixels() {
        let frame0: Vec<u8> = (0..16 * 16 * 4).map(|i| (i % 251) as u8).collect();
        let frame1: Vec<u8> = (0..16 * 16 * 4)
            .map(|i| ((i * 7 + 3) % 251) as u8)
            .collect();
        let anim = crate::sprites::test_frames(
            0,
            vec![frame0.clone(), frame1.clone()],
            r#"{"frametime":2,"interpolate":true}"#,
        );
        let mut scratch = Vec::new();
        let borrowed = anim.frame_pixels(1, 16, 16, &mut scratch);
        assert_eq!(borrowed, frame1.as_slice());
        assert_eq!(
            scratch.capacity(),
            0,
            "native-size square frame must borrow directly without allocating scratch"
        );

        // Resized case must match `resized_pixels` bit-for-bit and reuse scratch.
        let resized = anim.frame_pixels(0, 32, 32, &mut scratch).to_vec();
        assert_eq!(resized, anim.resized_pixels(0, 32, 32));
        let ptr = scratch.as_ptr();
        let cap = scratch.capacity();
        let resized2 = anim.frame_pixels(1, 32, 32, &mut scratch).to_vec();
        assert_eq!(resized2, anim.resized_pixels(1, 32, 32));
        assert_eq!(scratch.as_ptr(), ptr, "resized scratch must be reused");
        assert_eq!(scratch.capacity(), cap);
    }

    fn make_frame(size: u32, seed: u32) -> Vec<u8> {
        (0..size * size)
            .flat_map(|i| {
                let v = i
                    .wrapping_mul(2654435761)
                    .wrapping_add(seed.wrapping_mul(40503));
                [(v >> 3) as u8, (v >> 11) as u8, (v >> 19) as u8, 255]
            })
            .collect()
    }

    fn read_texture(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        texture: &wgpu::Texture,
    ) -> Vec<u8> {
        let (w, h) = (texture.width(), texture.height());
        let padded = (w * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(padded * h),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([encoder.finish()]);
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let data = buffer.slice(..).get_mapped_range().unwrap();
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for row in data.chunks(padded as usize) {
            out.extend_from_slice(&row[..w as usize * 4]);
        }
        out
    }

    fn dropped_hud_animation_upload_is_replayed(compute: bool) {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((adapter, device, queue)) = crate::gfx::test_gpu::optional_device() else {
            return;
        };
        use crate::gfx::animate::SpriteAnimator;
        if compute
            && !crate::gfx::test_gpu::require_support(
                SpriteAnimator::compute(&adapter, &device),
                "HUD GPU animation compute support",
            )
        {
            return;
        }

        let mut usage = wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC;
        if compute {
            usage |= wgpu::TextureUsages::STORAGE_BINDING;
        }
        let atlas = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("HUD animation recovery test atlas"),
            size: wgpu::Extent3d {
                width: 32,
                height: 16,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = atlas.create_view(&Default::default());
        let mut hud = super::super::HudRenderer::new(
            &device,
            wgpu::TextureFormat::Rgba8Unorm,
            &view,
            &view,
            &view,
            &device.create_sampler(&Default::default()),
            false,
        )
        .unwrap();
        let frames: Vec<_> = (1..=3).map(|seed| make_frame(16, seed)).collect();
        let control = make_frame(16, 20);
        let rect = |left: f32, right: f32| super::super::Rect {
            u0: left,
            v0: 0.0,
            u1: right,
            v1: 1.0,
            w: 16,
            h: 16,
        };
        hud.sprite_animations = vec![
            (
                rect(0.0, 0.5),
                crate::sprites::test_frames(0, frames.clone(), r#"{"frametime":1}"#),
                (usize::MAX, 0, 0),
            ),
            (
                rect(0.5, 1.0),
                crate::sprites::test_frames(
                    1,
                    vec![control.clone(), make_frame(16, 21)],
                    r#"{"frametime":100}"#,
                ),
                (usize::MAX, 0, 0),
            ),
        ];
        hud.gpu_animator = HudGpuAnimator::new(&device, &atlas, &hud.sprite_animations);
        if compute {
            let animator = hud.gpu_animator.as_ref().expect("GPU animator must exist");
            assert!(
                animator.cpu_fallback.is_empty(),
                "both test sprites must use compute"
            );
        } else {
            assert!(hud.gpu_animator.is_none());
        }
        hud.atlas_texture = Some(atlas.clone());
        // Ordinary stepped sprites do not read the mode inputs.
        let animator = SpriteAnimator::new(&device, &[], 16, &[], &[], 1, false);
        let mut uploads = crate::gfx::upload::Uploads::new(&device);
        let expected = |index: usize| {
            frames[index]
                .as_chunks::<64>()
                .0
                .iter()
                .zip(control.as_chunks::<64>().0.iter())
                .flat_map(|(left, right)| left.iter().chain(right).copied())
                .collect::<Vec<_>>()
        };
        let submit_tick = |hud: &mut super::super::HudRenderer,
                           uploads: &mut crate::gfx::upload::Uploads,
                           tick: u64| {
            let mut encoder = device.create_command_encoder(&Default::default());
            hud.animate(uploads, &mut encoder, tick, &animator);
            uploads.finish(&encoder);
            queue.submit([encoder.finish()]);
        };
        let assert_frame = |index, context| {
            assert!(
                read_texture(&device, &queue, &atlas) == expected(index),
                "{context}: HUD atlas must contain frame {index} and the stable control sprite"
            );
        };

        // Establish a successful upload and an ordinary transition first.
        submit_tick(&mut hud, &mut uploads, 0);
        assert_frame(0, "initial upload");
        submit_tick(&mut hud, &mut uploads, 1);
        assert_frame(1, "ordinary transition");

        // Match abandon_frame: the animation records its transition, but the
        // encoder is given up. Retire the staging chunks on the replacement
        // submission; none of the discarded texture work reaches the queue.
        let mut abandoned = device.create_command_encoder(&Default::default());
        hud.animate(&mut uploads, &mut abandoned, 2, &animator);
        drop(abandoned);
        let replacement = device.create_command_encoder(&Default::default());
        uploads.finish(&replacement);
        queue.submit([replacement.finish()]);
        assert_frame(1, "discarded encoder");

        // This is the HUD cache-invalidation call made by Renderer::upload_again.
        // On the next frame the renderer has also reset last_hud_animated_tick,
        // so it calls the animator again even when still sampling tick 2.
        hud.forget_pictures();
        submit_tick(&mut hud, &mut uploads, 2);
        assert_frame(2, "same-tick recovery");
        submit_tick(&mut hud, &mut uploads, 2);
        assert_frame(2, "same-tick stability after recovery");
    }

    #[test]
    fn dropped_cpu_hud_animation_upload_is_replayed() {
        dropped_hud_animation_upload_is_replayed(false);
    }

    #[test]
    fn dropped_gpu_hud_animation_upload_is_replayed() {
        dropped_hud_animation_upload_is_replayed(true);
    }

    #[test]
    fn gpu_and_cpu_hud_animators_match_pixel_for_pixel_every_tick() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((adapter, device, queue)) = crate::gfx::test_gpu::optional_device() else {
            return;
        };
        if !crate::gfx::test_gpu::require_support(
            crate::gfx::animate::SpriteAnimator::compute(&adapter, &device),
            "HUD GPU animation compute support",
        ) {
            return;
        }
        let (atlas_w, atlas_h) = (64u32, 64u32);
        let make_atlas = |usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Test HUD atlas"),
                size: wgpu::Extent3d {
                    width: atlas_w,
                    height: atlas_h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
        };
        let gpu_atlas = make_atlas(
            wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::COPY_SRC,
        );
        let cpu_atlas = make_atlas(wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC);

        // Two sprites in different size buckets: 16x16 interpolated + 32x32 stepped.
        let rect_a = super::super::Rect {
            u0: 0.0,
            v0: 0.0,
            u1: 16.0 / atlas_w as f32,
            v1: 16.0 / atlas_h as f32,
            w: 16,
            h: 16,
        };
        let anim_a = crate::sprites::test_frames(
            0,
            vec![make_frame(16, 1), make_frame(16, 2), make_frame(16, 3)],
            r#"{"frametime":3,"interpolate":true,"frames":[0,2,1]}"#,
        );
        let rect_b = super::super::Rect {
            u0: 16.0 / atlas_w as f32,
            v0: 0.0,
            u1: 48.0 / atlas_w as f32,
            v1: 32.0 / atlas_h as f32,
            w: 32,
            h: 32,
        };
        let anim_b = crate::sprites::test_frames(
            1,
            vec![make_frame(32, 10), make_frame(32, 11)],
            r#"{"frametime":2}"#,
        );
        let entries = vec![
            (rect_a, anim_a, (usize::MAX, 0, 0)),
            (rect_b, anim_b, (usize::MAX, 0, 0)),
        ];
        let mut gpu_entries = entries.clone();
        let mut pair_entries = entries.clone();
        let mut cpu_entries = entries;
        let mut gpu = HudGpuAnimator::new(&device, &gpu_atlas, &gpu_entries)
            .expect("compute-capable device should create HudGpuAnimator");
        // No budget: every sprite keeps only the two frames it shows on the GPU.
        let pair_atlas = make_atlas(gpu_atlas.usage() | wgpu::TextureUsages::TEXTURE_BINDING);
        let mut pairs = HudGpuAnimator::with_budget(&device, &pair_atlas, &pair_entries, 0)
            .expect("compute-capable device should create HudGpuAnimator");
        assert!(pairs.cpu_fallback.is_empty());
        assert!((pairs.sprites.iter()).all(|s| matches!(s.frames, Frames::Pair { .. })));
        // The sheets a pack's `core/item` samples follow that atlas: one written by the
        // compute pass, one by copy commands.
        let sheets = [
            wgpu::TextureUsages::STORAGE_BINDING,
            wgpu::TextureUsages::empty(),
        ]
        .map(|usage| {
            let sheet =
                make_atlas(usage | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC);
            // Swapped rows: `a` under `b`'s row, `b` at the left edge.
            let to = [[40, 40], [0, 8]];
            let copies = (pair_entries.iter().zip(to).enumerate())
                .map(|(i, ((rect, ..), to))| (smallvec::smallvec![i], *rect, to))
                .collect();
            let copies =
                crate::hud::copy_sprites::SpriteCopies::new(&device, &pair_atlas, &sheet, copies);
            assert_eq!(copies.compute(), !usage.is_empty());
            (sheet, copies)
        });
        let mut sheets = sheets;

        let mut uploads = crate::gfx::upload::Uploads::new(&device);
        let mut scratch = AnimateScratch::default();
        let mut writes = Vec::new();

        // Rows of the 64 texel wide pictures.
        let region = |pixels: &[u8], [x, y]: [usize; 2], side: usize| -> Vec<u8> {
            (y..y + side)
                .flat_map(|row| &pixels[(row * 64 + x) * 4..(row * 64 + x + side) * 4])
                .copied()
                .collect()
        };

        for tick in [0u64, 0, 1, 2, 3, 4, 7, 7] {
            let mut encoder = device.create_command_encoder(&Default::default());
            let mut changed = vec![false; gpu_entries.len()];
            let gpu_jobs = gpu.record(
                &mut uploads,
                &mut encoder,
                &mut gpu_entries,
                tick,
                None,
                &mut changed,
            );
            assert_eq!(gpu_jobs, changed.iter().filter(|&&c| c).count());
            // A frame given up: its uploads never happen, and the next one makes them again.
            if tick == 3 {
                let mut dropped = device.create_command_encoder(&Default::default());
                pairs.record(
                    &mut uploads,
                    &mut dropped,
                    &mut pair_entries,
                    tick,
                    None,
                    &mut [false; 2],
                );
                for (_, _, previous) in &mut pair_entries {
                    *previous = (usize::MAX, 0, 0);
                }
            }
            changed.fill(false);
            pairs.record(
                &mut uploads,
                &mut encoder,
                &mut pair_entries,
                tick,
                None,
                &mut changed,
            );
            for (sheet, copies) in &mut sheets {
                copies.record(&mut uploads, &mut encoder, &pair_atlas, sheet, &changed);
            }

            let mut cpu_updates = 0usize;
            for (rect, anim, prev) in &mut cpu_entries {
                let blend = anim.blend(tick);
                let state = (blend.frame, blend.next, blend.millis);
                if state == *prev {
                    continue;
                }
                upload_cpu_sprite(
                    &mut uploads,
                    &mut encoder,
                    &cpu_atlas,
                    (*rect, 0),
                    anim,
                    blend,
                    &mut scratch,
                );
                *prev = state;
                cpu_updates += 1;
            }
            assert_eq!(gpu_jobs, cpu_updates, "tick {tick}");
            writes.push(cpu_updates);

            uploads.finish(&encoder);
            queue.submit([encoder.finish()]);
            assert_eq!(
                read_texture(&device, &queue, &gpu_atlas),
                read_texture(&device, &queue, &cpu_atlas),
                "GPU and CPU HUD atlases must match bit-for-bit at tick {tick}"
            );
            let atlas = read_texture(&device, &queue, &pair_atlas);
            assert_eq!(
                atlas,
                read_texture(&device, &queue, &cpu_atlas),
                "two frames on the GPU must show what the CPU does at tick {tick}"
            );
            for (sheet, _) in &sheets {
                let sheet = read_texture(&device, &queue, sheet);
                for (from, to, side) in [([0, 0], [40, 40], 16), ([16, 0], [0, 8], 32)] {
                    assert_eq!(
                        region(&sheet, to, side),
                        region(&atlas, from, side),
                        "the item sheet must show the atlas's sprite at tick {tick}"
                    );
                }
            }
        }
        // Tick 0: both; duplicate 0: 0; 1: interpolated a only; 2: a + b; 3: a only; 4: a + b;
        // 7: a + b (from 4 -> 7, b changes from frame 0 to frame 1); duplicate 7: 0.
        assert_eq!(writes, [2, 0, 1, 2, 1, 2, 2, 0]);
    }
}

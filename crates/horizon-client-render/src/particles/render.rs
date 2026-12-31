const PARTICLE_LIGHT_CACHE_SIZE: usize = 64;
const DENSE_LIGHT_CACHE_THRESHOLD: usize = 32;
const SMALL_LIGHT_CACHE_SIZE: usize = 16;
const DENSE_LIGHT_CACHE_SIZE: usize = 512;
const MAX_INITIAL_PARTICLE_QUADS: usize = 256;

#[derive(Clone, Copy)]
struct CachedParticleLight {
    block: [i32; 3],
    packed: u8,
}

struct ParticleLightCache {
    entries: [Option<CachedParticleLight>; PARTICLE_LIGHT_CACHE_SIZE],
}

impl Default for ParticleLightCache {
    fn default() -> Self {
        Self {
            entries: [None; PARTICLE_LIGHT_CACHE_SIZE],
        }
    }
}

impl ParticleLightCache {
    #[inline]
    fn get(&mut self, block: [i32; 3], light_at: &dyn Fn([i32; 3]) -> u8) -> u8 {
        let hash = (block[0] as u32).wrapping_mul(73_856_093)
            ^ (block[1] as u32).wrapping_mul(19_349_663)
            ^ (block[2] as u32).wrapping_mul(83_492_791);
        let slot = hash as usize & (PARTICLE_LIGHT_CACHE_SIZE - 1);
        if let Some(entry) = self.entries[slot]
            && entry.block == block
        {
            return entry.packed;
        }
        let packed = light_at(block);
        self.entries[slot] = Some(CachedParticleLight { block, packed });
        packed
    }
}

#[derive(Clone, Copy)]
struct LightCacheSlot {
    block: [i32; 3],
    generation: u16,
    packed: u8,
}

impl LightCacheSlot {
    const EMPTY: Self = Self {
        block: [0; 3],
        generation: 0,
        packed: 0,
    };
}

/// Reusable 512-entry direct-mapped block-light cache cleared in O(1) via a
/// per-frame generation stamp, lazily allocated only on dense particle frames.
struct DenseLightCache {
    entries: Box<[LightCacheSlot]>,
    generation: u16,
}

impl DenseLightCache {
    fn new() -> Self {
        Self {
            entries: vec![LightCacheSlot::EMPTY; DENSE_LIGHT_CACHE_SIZE].into_boxed_slice(),
            generation: 0,
        }
    }

    fn begin_frame(&mut self) -> (&mut [LightCacheSlot], u16) {
        self.generation = self.generation.wrapping_add(1);
        if self.generation == 0 {
            for entry in &mut self.entries {
                entry.generation = 0;
            }
            self.generation = 1;
        }
        (&mut self.entries, self.generation)
    }
}

struct FrameLightCache<'a> {
    entries: &'a mut [LightCacheSlot],
    mask: usize,
    generation: u16,
    last_block: [i32; 3],
    last_packed: u8,
    has_last: bool,
}

impl<'a> FrameLightCache<'a> {
    #[inline]
    fn new(entries: &'a mut [LightCacheSlot], generation: u16) -> Self {
        debug_assert!(entries.len().is_power_of_two());
        let mask = entries.len() - 1;
        Self {
            entries,
            mask,
            generation,
            last_block: [0; 3],
            last_packed: 0,
            has_last: false,
        }
    }

    #[inline(always)]
    fn get(&mut self, block: [i32; 3], light_at: &dyn Fn([i32; 3]) -> u8) -> u8 {
        if self.has_last && self.last_block == block {
            return self.last_packed;
        }
        let hash = (block[0] as u32).wrapping_mul(73_856_093)
            ^ (block[1] as u32).wrapping_mul(19_349_663)
            ^ (block[2] as u32).wrapping_mul(83_492_791);
        let slot = ((hash ^ (hash >> 9)) as usize) & self.mask;
        if let Some(entry) = self.entries.get_mut(slot) {
            if entry.generation == self.generation && entry.block == block {
                self.last_block = block;
                self.last_packed = entry.packed;
                self.has_last = true;
                return entry.packed;
            }
            let packed = light_at(block);
            *entry = LightCacheSlot {
                block,
                generation: self.generation,
                packed,
            };
            self.last_block = block;
            self.last_packed = packed;
            self.has_last = true;
            return packed;
        }
        light_at(block)
    }
}

fn below_half_pixel(radius: f64, distance_squared: f64, pixel_focal_length: f32) -> bool {
    let projected_limit = 4.0 * radius * f64::from(pixel_focal_length);
    radius.is_finite()
        && radius >= 0.0
        && distance_squared.is_finite()
        && distance_squared > 0.0
        && pixel_focal_length.is_finite()
        && pixel_focal_length > 0.0
        && projected_limit.is_finite()
        && projected_limit * projected_limit < distance_squared
}

impl ParticleEngine {
    /// The particles that `entries` name, as lights: where each is this frame, its entry's colour
    /// as RGB and reach, and its alpha as the intensity.
    pub fn lights(
        &self,
        entries: &[horizon_shader_api::manifest::ParticleLight],
        partial: f32,
    ) -> Vec<([f64; 3], u32, f32, f32)> {
        if self.particles.is_empty() || entries.is_empty() {
            return Vec::new();
        }
        let mut shining: smallvec::SmallVec<[(ParticleType, u32, f32); 16]> =
            smallvec::SmallVec::new();
        let mut mask = 0u128;
        let mut has_high = false;
        for e in entries {
            let [r, g, b] = e.color.map(|c| (c.clamp(0.0, 1.0) * 255.0) as u32);
            let rgb = (r << 16) | (g << 8) | b;
            for name in &e.particles {
                let Some(ty) = ParticleType::from_name(name) else {
                    continue;
                };
                shining.push((ty, rgb, e.reach));
                let idx = ty as usize;
                if idx < 128 {
                    mask |= 1u128 << idx;
                } else {
                    has_high = true;
                }
            }
        }
        if shining.is_empty() {
            return Vec::new();
        }
        let f = f64::from(partial);
        let mut out = Vec::new();
        for p in &self.particles {
            let idx = p.ty as usize;
            let maybe_shining = if idx < 128 {
                (mask & (1u128 << idx)) != 0
            } else {
                has_high
            };
            if maybe_shining
                && p.rgba[3] > 0.0
                && let Some(&(_, rgb, reach)) = shining.iter().find(|&&(ty, ..)| ty == p.ty)
            {
                let at = [
                    p.previous[0]
                        + (p.position[0] - p.previous[0]) * f
                        + f64::from(p.render_offset[0]),
                    p.previous[1]
                        + (p.position[1] - p.previous[1]) * f
                        + f64::from(p.render_offset[1]),
                    p.previous[2]
                        + (p.position[2] - p.previous[2]) * f
                        + f64::from(p.render_offset[2]),
                ];
                out.push((at, rgb, reach, p.rgba[3].clamp(0.0, 1.0)));
            }
        }
        out
    }

    /// Camera-facing quads (`QuadParticleRenderState.renderRotatedQuad`), turned by
    /// `Camera.rotation()`: `rotationYXZ(PI - yRot, -xRot, 0)`.
    pub fn render(
        &self,
        camera: DVec3,
        base: Quat,
        partial: f32,
        light_at: &dyn Fn([i32; 3]) -> u8,
        out: &mut Vec<Vertex>,
    ) {
        self.render_in_view(camera, base, partial, None, light_at, out);
    }

    /// Render particles after rejecting view-frustum misses and any particles
    /// the caller proves hidden behind opaque terrain.
    pub fn render_culled(
        &self,
        camera: DVec3,
        base: Quat,
        partial: f32,
        pixel_focal_length: f32,
        culling_enabled: bool,
        frustum: Option<&crate::gfx::JoinedFrusta>,
        occluded: impl FnMut([f64; 3], [f64; 3]) -> bool,
        light_at: &dyn Fn([i32; 3]) -> u8,
        out: &mut Vec<Vertex>,
    ) {
        self.render_quads_culled(
            camera,
            base,
            partial,
            pixel_focal_length,
            culling_enabled,
            frustum,
            occluded,
            light_at,
            out,
            None,
        );
    }

    /// [`Self::render_culled`], with `quads` (when given) taking the frame's quads that are not
    /// additive as records instead of `out` their vertices, for the renderer to expand
    /// (`Renderer::stage_particle_quads`). `quads.cut` is `out`'s length before: where they go.
    pub fn render_quads_culled(
        &self,
        camera: DVec3,
        base: Quat,
        partial: f32,
        pixel_focal_length: f32,
        culling_enabled: bool,
        frustum: Option<&crate::gfx::JoinedFrusta>,
        mut occluded: impl FnMut([f64; 3], [f64; 3]) -> bool,
        light_at: &dyn Fn([i32; 3]) -> u8,
        out: &mut Vec<Vertex>,
        quads: Option<&mut ParticleQuads>,
    ) {
        if !culling_enabled {
            self.render_quads_in_view(camera, base, partial, frustum, light_at, out, quads);
            return;
        }
        self.render_inner::<true>(
            camera,
            base,
            partial,
            pixel_focal_length,
            frustum,
            &mut occluded,
            light_at,
            out,
            quads,
        );
    }

    /// Every live particle in draw order: the built-in group's, then each registered group's in
    /// registration order, with the blend that group sets (none for the built-in group).
    #[allow(dead_code)]
    fn drawn(&self) -> impl Iterator<Item = (&Particle, Option<ParticleBlend>)> {
        self.particles.iter().map(|p| (p, None)).chain(
            self.groups
                .iter()
                .flat_map(|g| g.particles.iter().map(|p| (p, Some(g.blend)))),
        )
    }

    #[allow(clippy::too_many_lines)]
    fn render_slice<'s, const CULL: bool>(
        &'s self,
        particles: &'s [Particle],
        blend: Option<ParticleBlend>,
        camera: DVec3,
        basis: BillboardBasis,
        partial: f32,
        pixel_focal_length: f32,
        has_focal: bool,
        frustum: Option<&crate::gfx::JoinedFrusta>,
        view: Option<&crate::gfx::JoinedFrusta>,
        section_cache: &mut Option<ParticleSectionFrustumCache>,
        occluded: &mut dyn FnMut([f64; 3], [f64; 3]) -> bool,
        light_cache: &mut FrameLightCache<'_>,
        light_at: &dyn Fn([i32; 3]) -> u8,
        out: &mut Vec<Vertex>,
        additive_guard: &mut Option<MutexGuard<'s, Vec<Vertex>>>,
        additive_cleared: &mut bool,
        quads: &mut Option<&mut ParticleQuads>,
    ) {
        let partial_f64 = f64::from(partial);
        let mut last_named: Option<(&'s str, Option<(Rect, bool)>)> = None;
        let mut out_reserved = false;
        for (idx, p) in particles.iter().enumerate() {
            if p.no_render {
                continue;
            }
            if let Some(view) = view
                && !view_cull::in_view(view, p, camera)
            {
                continue;
            }
            match p.behaviour {
                // SparkParticle.extract: twinkling sparks blink after a third of their life.
                Behaviour::Spark { twinkle: true, .. }
                    if p.age >= p.lifetime / 3 && ((p.age + p.lifetime) / 3) % 2 != 0 =>
                {
                    continue;
                }
                Behaviour::Shriek { delay } if delay > 0 => continue,
                _ => {}
            }
            let culled_geometry = if CULL {
                let wx = p.previous[0]
                    + (p.position[0] - p.previous[0]) * partial_f64
                    + f64::from(p.render_offset[0]);
                let wy = p.previous[1]
                    + (p.position[1] - p.previous[1]) * partial_f64
                    + f64::from(p.render_offset[1]);
                let wz = p.previous[2]
                    + (p.position[2] - p.previous[2]) * partial_f64
                    + f64::from(p.render_offset[2]);
                let center = FVec3::new(
                    (wx - camera.x) as f32,
                    (wy - camera.y) as f32,
                    (wz - camera.z) as f32,
                );
                let size = p.quad_size(partial);
                // Every generated quad vertex is sqrt(2) * size from its center,
                // including the rotated two-quad particle types.
                let radius = f64::from(size.abs()) * std::f64::consts::SQRT_2 + 0.05;
                if let Some(frustum) = frustum {
                    if let Some(section_cache) = section_cache.as_mut() {
                        match section_cache.result([wx, wy, wz], camera, radius, frustum) {
                            SectionFrustumResult::Outside => continue,
                            SectionFrustumResult::Intersects
                                if !frustum.intersects_sphere(center, radius as f32) =>
                            {
                                continue;
                            }
                            SectionFrustumResult::Inside | SectionFrustumResult::Intersects => {}
                        }
                    } else if !frustum.intersects_sphere(center, radius as f32) {
                        continue;
                    }
                }
                if has_focal
                    && below_half_pixel(
                        radius,
                        f64::from(center.length_squared()),
                        pixel_focal_length,
                    )
                {
                    continue;
                }
                if occluded(
                    [wx - radius, wy - radius, wz - radius],
                    [wx + radius, wy + radius, wz + radius],
                ) {
                    continue;
                }
                Some((center, size))
            } else {
                None
            };
            // `SubmitNodeCollection.submitQuadParticleGroup`: the translucent
            // layer draws after translucent terrain, so a crumb of stained
            // glass cannot hide the glass behind it (`getLayer`).
            let (r, sprite_translucent) = match &p.sprite {
                Sprite::Index(i) => {
                    let Some(rect) = self.rects.get(*i as usize).copied().flatten() else {
                        continue;
                    };
                    let translucent = if p.additive || blend.is_some() {
                        false
                    } else {
                        p.ty.translucent_layer()
                            || matches!(p.behaviour, Behaviour::Controlled { translucent: true })
                            || matches!(p.behaviour, Behaviour::Mod { alpha, .. } if alpha != [1.0; 2])
                    };
                    (rect, translucent)
                }
                Sprite::Named(name) => {
                    let found = match last_named {
                        Some((prev, cached)) if prev == name.as_str() => cached,
                        _ => {
                            let entry = self.atlas.get(name).copied();
                            last_named = Some((name.as_str(), entry));
                            entry
                        }
                    };
                    let Some((rect, translucent)) = found else {
                        continue;
                    };
                    (rect, translucent)
                }
            };
            let (center, size) = culled_geometry.unwrap_or_else(|| {
                let wx = p.previous[0]
                    + (p.position[0] - p.previous[0]) * partial_f64
                    + f64::from(p.render_offset[0]);
                let wy = p.previous[1]
                    + (p.position[1] - p.previous[1]) * partial_f64
                    + f64::from(p.render_offset[1]);
                let wz = p.previous[2]
                    + (p.position[2] - p.previous[2]) * partial_f64
                    + f64::from(p.render_offset[2]);
                (
                    FVec3::new(
                        (wx - camera.x) as f32,
                        (wy - camera.y) as f32,
                        (wz - camera.z) as f32,
                    ),
                    p.quad_size(partial),
                )
            });
            let mut alpha = p.rgba[3];
            // OverlayParticle.extract: the flash fades as it pulses.
            if p.ty == ParticleType::Flash {
                alpha = 0.6 - (p.age as f32 + partial - 1.0) * 0.25 * 0.5;
            }
            let mut rgb = [p.rgba[0], p.rgba[1], p.rgba[2]];
            match p.behaviour {
                Behaviour::FlyTowards { alpha: la, .. } => {
                    alpha = lifetime_alpha(la, p.age, p.lifetime, partial);
                }
                // ShriekParticle.extract: two tilted quads, fading out.
                Behaviour::Shriek { .. } => {
                    alpha = 1.0 - ((p.age as f32 + partial) / p.lifetime as f32).clamp(0.0, 1.0);
                }
                // DustColorTransitionParticle.lerpColors.
                Behaviour::Transition { from, to } => {
                    let t = (p.age as f32 + partial) / (p.lifetime as f32 + 1.0);
                    rgb = [
                        from[0] + (to[0] - from[0]) * t,
                        from[1] + (to[1] - from[1]) * t,
                        from[2] + (to[2] - from[2]) * t,
                    ];
                }
                _ => {}
            }
            let light = particle_light(p, partial, light_cache, light_at);
            let c = |v: f32| (v.clamp(0.0, 1.0) * 255.0) as u32;
            let color = (c(alpha) << 24) | (c(rgb[2]) << 16) | (c(rgb[1]) << 8) | c(rgb[0]);
            let additive = p.additive || blend == Some(ParticleBlend::Additive);
            let overlay = if additive {
                crate::gfx::ADDITIVE_PARTICLE_OVERLAY
            } else if match blend {
                Some(ParticleBlend::Opaque) => false,
                Some(ParticleBlend::Translucent) => true,
                Some(_) | None => sprite_translucent,
            } {
                crate::gfx::TRANSLUCENT_PARTICLE_OVERLAY
            } else {
                0
            };
            let layer_hdr = overlay | (u32::from(hdr_tier(p.ty)) << 16);
            // A Polytone model's faces have corners of their own, which no record holds: from the
            // first one on, the frame's quads are vertices again, those recorded so far first, so
            // the stream keeps its order.
            if p.model.is_some()
                && !additive
                && let Some(records) = quads.take()
            {
                records.expand_into(out);
            }
            let target: &mut Vec<Vertex> = if additive {
                additive_guard.get_or_insert_with(|| {
                    let mut guard = self.additive.lock().unwrap_or_else(|e| e.into_inner());
                    if !*additive_cleared {
                        guard.clear();
                        *additive_cleared = true;
                    }
                    guard
                })
            } else {
                if !out_reserved {
                    out_reserved = true;
                    let remaining = particles.len() - idx;
                    let est_quads = if !CULL && frustum.is_none() {
                        remaining
                    } else {
                        (remaining / 2).max(1)
                    };
                    out.reserve(est_quads.min(MAX_INITIAL_PARTICLE_QUADS) * 4);
                }
                out
            };
            // A Polytone model particle: its model's faces, scaled by its size and turned as
            // its quad would be.
            if let Some(model) = &p.model {
                let rotation = particle_rotation(p, center, partial, basis.base);
                target.reserve(model.quads.len() * 4);
                for quad in &model.quads {
                    let Some(&(r, _)) = self.atlas.get(&quad.sprite) else {
                        continue;
                    };
                    let (du, dv) = (r.u1 - r.u0, r.v1 - r.v0);
                    let verts = array::from_fn::<_, 4, _>(|i| Vertex {
                        normal: [0; 4],
                        pos: (center + rotation * (quad.corners[i] * size)).to_array(),
                        uv: [r.u0 + du * quad.uv[i][0], r.v0 + dv * quad.uv[i][1]],
                        layer: layer_hdr,
                        color,
                        light,
                        glint_uv: [0.0, 0.0],
                    });
                    target.extend_from_slice(&verts);
                }
                continue;
            }
            // A quad that is not additive goes to the renderer as a record while it takes them.
            let mut target = QuadTarget {
                vertices: target,
                records: if additive { None } else { quads.as_deref_mut() },
            };
            let target = &mut target;
            let (du, dv) = (r.u1 - r.u0, r.v1 - r.v0);
            let uv = [
                r.u0 + du * p.uv[0],
                r.v0 + dv * p.uv[1],
                r.u0 + du * p.uv[2],
                r.v0 + dv * p.uv[3],
            ];
            match p.behaviour {
                Behaviour::Shriek { .. } => {
                    emit_rotated_quad(
                        target,
                        center,
                        Quat::from_rotation_x(-std::f32::consts::FRAC_PI_3),
                        size,
                        uv,
                        layer_hdr,
                        color,
                        light,
                    );
                    emit_rotated_quad(
                        target,
                        center,
                        Quat::from_euler(
                            glam::EulerRot::YXZ,
                            -std::f32::consts::PI,
                            std::f32::consts::FRAC_PI_3,
                            0.0,
                        ),
                        size,
                        uv,
                        layer_hdr,
                        color,
                        light,
                    );
                }
                // VibrationSignalParticle.extract: two quads along the flight.
                Behaviour::Vibration {
                    rot,
                    rot_o,
                    pitch,
                    pitch_o,
                    ..
                } => {
                    let sway =
                        ((p.age as f32 + partial - std::f32::consts::TAU) * 0.05).sin() * 2.0;
                    let lerped_rot = rot_o + (rot - rot_o) * partial;
                    let lerped_pitch =
                        pitch_o + (pitch - pitch_o) * partial + std::f32::consts::FRAC_PI_2;
                    let q_sway = Quat::from_rotation_y(sway);
                    emit_rotated_quad(
                        target,
                        center,
                        Quat::from_rotation_y(lerped_rot)
                            * Quat::from_rotation_x(-lerped_pitch)
                            * q_sway,
                        size,
                        uv,
                        layer_hdr,
                        color,
                        light,
                    );
                    emit_rotated_quad(
                        target,
                        center,
                        Quat::from_rotation_y(-std::f32::consts::PI + lerped_rot)
                            * Quat::from_rotation_x(lerped_pitch)
                            * q_sway,
                        size,
                        uv,
                        layer_hdr,
                        color,
                        light,
                    );
                }
                _ if p.orientation != polytone_gpu::Orientation::Camera => {
                    let rotation = particle_rotation(p, center, partial, basis.base);
                    emit_rotated_quad(target, center, rotation, size, uv, layer_hdr, color, light);
                }
                _ if p.roll != 0.0 => {
                    let (sin, cos) = (p.o_roll + (p.roll - p.o_roll) * partial).sin_cos();
                    let a = cos + sin;
                    let b = cos - sin;
                    let d0 = (basis.right * a - basis.up * b) * size;
                    let d1 = (basis.right * b + basis.up * a) * size;
                    emit_quad(target, center, d0, d1, uv, layer_hdr, color, light);
                }
                _ => {
                    emit_quad(
                        target,
                        center,
                        basis.c0 * size,
                        basis.c1 * size,
                        uv,
                        layer_hdr,
                        color,
                        light,
                    );
                }
            }
        }
    }

    fn render_inner<const CULL: bool>(
        &self,
        camera: DVec3,
        base: Quat,
        partial: f32,
        pixel_focal_length: f32,
        frustum: Option<&crate::gfx::JoinedFrusta>,
        occluded: &mut dyn FnMut([f64; 3], [f64; 3]) -> bool,
        light_at: &dyn Fn([i32; 3]) -> u8,
        out: &mut Vec<Vertex>,
        mut quads: Option<&mut ParticleQuads>,
    ) {
        if let Some(records) = quads.as_deref_mut() {
            records.clear();
            records.cut = out.len() as u32;
        }
        let live_count = self.len();
        let has_gpu = self.polytone_gpu.iter().any(|store| store.len() > 0);
        if live_count == 0 && !has_gpu {
            if self.has_additive.swap(false, Ordering::AcqRel) {
                self.additive
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clear();
            }
            return;
        }
        let mut additive_cleared = !self.has_additive.swap(false, Ordering::AcqRel);
        let mut additive_guard: Option<MutexGuard<'_, Vec<Vertex>>> = None;

        if live_count > 0 {
            let mut small_light = [LightCacheSlot::EMPTY; SMALL_LIGHT_CACHE_SIZE];
            let mut dense_guard = (live_count > DENSE_LIGHT_CACHE_THRESHOLD).then(|| {
                self.dense_light_cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
            });
            let mut light_cache = if let Some(guard) = dense_guard.as_mut() {
                let cache = guard.get_or_insert_with(DenseLightCache::new);
                let (entries, generation) = cache.begin_frame();
                FrameLightCache::new(entries, generation)
            } else {
                FrameLightCache::new(&mut small_light, 1)
            };
            // For single-group particle counts (up to MAX_PARTICLES), testing the
            // sphere directly against the frustum planes in registers is faster
            // than hashing a 3 KiB section cache (and avoids zeroing it per frame).
            let mut section_cache = (CULL && frustum.is_some() && live_count > MAX_PARTICLES)
                .then(ParticleSectionFrustumCache::default);
            let view = frustum.map(|f| f.pulled_back(PARTICLE_FRUSTUM_OFFSET));
            let basis = BillboardBasis::new(base);
            let has_focal = pixel_focal_length.is_finite() && pixel_focal_length > 0.0;
            if !self.particles.is_empty() {
                self.render_slice::<CULL>(
                    &self.particles,
                    None,
                    camera,
                    basis,
                    partial,
                    pixel_focal_length,
                    has_focal,
                    frustum,
                    view.as_ref(),
                    &mut section_cache,
                    occluded,
                    &mut light_cache,
                    light_at,
                    out,
                    &mut additive_guard,
                    &mut additive_cleared,
                    &mut quads,
                );
            }
            for group in &self.groups {
                if !group.particles.is_empty() {
                    self.render_slice::<CULL>(
                        &group.particles,
                        Some(group.blend),
                        camera,
                        basis,
                        partial,
                        pixel_focal_length,
                        has_focal,
                        frustum,
                        view.as_ref(),
                        &mut section_cache,
                        occluded,
                        &mut light_cache,
                        light_at,
                        out,
                        &mut additive_guard,
                        &mut additive_cleared,
                        &mut quads,
                    );
                }
            }
        }
        if has_gpu {
            let mut gpu_light_cache = ParticleLightCache::default();
            let additive = additive_guard.get_or_insert_with(|| {
                let mut guard = self.additive.lock().unwrap_or_else(|e| e.into_inner());
                if !additive_cleared {
                    guard.clear();
                    additive_cleared = true;
                }
                guard
            });
            for store in &self.polytone_gpu {
                if store.len() > 0 {
                    store.render(
                        &self.atlas,
                        camera,
                        base,
                        self.polytone_ticks,
                        partial,
                        &mut gpu_light_cache,
                        light_at,
                        out,
                        additive,
                    );
                }
            }
        }
        let produced_additive = additive_guard.as_ref().is_some_and(|v| !v.is_empty());
        drop(additive_guard);
        if !additive_cleared {
            self.additive
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
        } else if produced_additive {
            self.has_additive.store(true, Ordering::Release);
        }
    }
}

#[derive(Clone, Copy)]
struct BillboardBasis {
    right: FVec3,
    up: FVec3,
    c0: FVec3,
    c1: FVec3,
    base: Quat,
}

impl BillboardBasis {
    #[inline]
    fn new(base: Quat) -> Self {
        Self {
            right: base * FVec3::X,
            up: base * FVec3::Y,
            c0: base * FVec3::new(1.0, -1.0, 0.0),
            c1: base * FVec3::new(1.0, 1.0, 0.0),
            base,
        }
    }
}

#[inline]
fn particle_rotation(p: &Particle, center: FVec3, partial: f32, base: Quat) -> Quat {
    if p.orientation == polytone_gpu::Orientation::Euler {
        let x = p.o_euler_rot[0] + (p.euler_rot[0] - p.o_euler_rot[0]) * partial;
        let y = p.o_euler_rot[1] + (p.euler_rot[1] - p.o_euler_rot[1]) * partial;
        let z = p.o_euler_rot[2] + (p.euler_rot[2] - p.o_euler_rot[2]) * partial;
        Quat::from_rotation_x(x) * Quat::from_rotation_y(y) * Quat::from_rotation_z(z)
    } else if p.orientation != polytone_gpu::Orientation::Camera {
        // A custom particle's `movement_aligned` quad has its texture's top against
        // its motion (measured in Java: a light ray rising toward the noon sun hangs
        // below the leaves it starts at); a GPU particle's has it along its motion.
        let velocity = -FVec3::new(
            p.velocity[0] as f32,
            p.velocity[1] as f32,
            p.velocity[2] as f32,
        );
        let roll = p.o_roll + (p.roll - p.o_roll) * partial;
        polytone_gpu::orient(p.orientation, center, velocity, roll, base)
    } else if p.roll != 0.0 {
        base * Quat::from_rotation_z(p.o_roll + (p.roll - p.o_roll) * partial)
    } else {
        base
    }
}

#[inline(always)]
fn particle_light(
    p: &Particle,
    partial: f32,
    light_cache: &mut FrameLightCache<'_>,
    light_at: &dyn Fn([i32; 3]) -> u8,
) -> u32 {
    match p.light {
        Light::World => {
            let packed = light_cache.get(ParticleLevel::block_at(p.position), light_at);
            u32::from(packed & 0xF0) | (u32::from(packed & 0x0F) << 12)
        }
        Light::FullBright => 240 | (240 << 8),
        Light::Block15 => {
            let packed = light_cache.get(ParticleLevel::block_at(p.position), light_at);
            u32::from(packed & 0xF0) | (240 << 8)
        }
        Light::Firefly => {
            let block_light =
                (255.0 * fade_amount(p.lifetime_progress(p.age as f32 + partial), 0.1, 0.3)) as u32;
            block_light << 8
        }
        _ => {
            let packed = light_cache.get(ParticleLevel::block_at(p.position), light_at);
            let (sky_light, block_light) = p.light_coords(
                partial,
                u32::from(packed & 0xF0),
                u32::from(packed & 0x0F) * 16,
            );
            sky_light | (block_light << 8)
        }
    }
}

/// Where a particle's quads go: its vertices, or records for the renderer to expand.
struct QuadTarget<'a> {
    vertices: &'a mut Vec<Vertex>,
    records: Option<&'a mut ParticleQuads>,
}

/// One quad with corners `center ± d0` and `center ± d1` ([`ParticleQuad`]): a record where the
/// target takes them for its layer, its vertices otherwise.
#[inline(always)]
fn emit_quad(
    target: &mut QuadTarget<'_>,
    center: FVec3,
    d0: FVec3,
    d1: FVec3,
    uv: [f32; 4],
    layer: u32,
    color: u32,
    light: u32,
) {
    let quad = ParticleQuad {
        center: center.to_array(),
        layer,
        d0: d0.to_array(),
        color,
        d1: d1.to_array(),
        light,
        uv,
    };
    match target
        .records
        .as_deref_mut()
        .and_then(|records| records.list(layer))
    {
        Some(list) => list.push(quad),
        None => target.vertices.extend_from_slice(&quad.vertices()),
    }
}

#[inline]
fn emit_rotated_quad(
    target: &mut QuadTarget<'_>,
    center: FVec3,
    rotation: Quat,
    size: f32,
    uv: [f32; 4],
    layer: u32,
    color: u32,
    light: u32,
) {
    let d0 = rotation * FVec3::new(1.0, -1.0, 0.0) * size;
    let d1 = rotation * FVec3::new(1.0, 1.0, 0.0) * size;
    emit_quad(target, center, d0, d1, uv, layer, color, light);
}
/// How brightly particle `ty` shines in HDR output, as `mesher::hdr_tier`: flames,
/// glowing drops and fireworks, not their smoke.
fn hdr_tier(ty: ParticleType) -> u8 {
    use ParticleType as P;
    match ty {
        P::Flame
        | P::SoulFireFlame
        | P::CopperFireFlame
        | P::SmallFlame
        | P::Lava
        | P::DrippingLava
        | P::FallingLava
        | P::LandingLava
        | P::DrippingDripstoneLava
        | P::FallingDripstoneLava => crate::mesher::INCANDESCENT,
        P::DrippingObsidianTear | P::FallingObsidianTear | P::LandingObsidianTear => {
            crate::mesher::LOW
        }
        // FireworkParticles: the sparks and the flash of the burst.
        P::Firework | P::Flash => crate::mesher::BRIGHT,
        _ => 0,
    }
}
/// `Particle.LifetimeAlpha.currentAlphaForAge`.
fn lifetime_alpha(a: [f32; 4], age: i32, lifetime: i32, partial: f32) -> f32 {
    let t = ((age as f32 + partial) / lifetime as f32 - a[2]) / (a[3] - a[2]);
    if (a[0] - a[1]).abs() < 1.0e-5 {
        a[0]
    } else {
        a[0] + (a[1] - a[0]) * t.clamp(0.0, 1.0)
    }
}

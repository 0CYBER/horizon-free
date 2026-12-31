use super::*;

// ---------------------------------------------------------------------------
// Stacks
// ---------------------------------------------------------------------------

/// An NBT value as the JSON its component codec reads.
pub fn tag_json(tag: &Tag) -> Value {
    horizon_client_core::component_codec::raw_tag_json(tag)
}
/// The resolver's view of a client stack: its item, count and component patch.
pub fn stack_view(stack: &crate::items::ItemStack) -> StackView {
    let mut view = StackView::new(&stack.item, stack.count as i32);
    view.bundle_selected = stack.data().map_or(-1, |d| d.bundle_selected.0);
    if let Some(Tag::Compound(c)) = crate::item_data::components_tag(stack.damage, stack.data()) {
        for (k, v) in &c {
            let key = k.to_string_lossy();
            match key.strip_prefix('!') {
                Some(removed) => view.patch.insert(removed.to_owned(), None),
                None => {
                    let value =
                        horizon_client_core::component_codec::nbt_component_to_json(&key, v);
                    view.patch.insert(key, Some(value))
                }
            };
        }
    }
    view
}

thread_local! {
    /// The views [`stack_view_shared`] kept.
    static KEPT_VIEWS: std::cell::RefCell<crate::stack_memo::StackMemo<std::sync::Arc<StackView>>> =
        const { std::cell::RefCell::new(crate::stack_memo::StackMemo::new()) };
}
/// [`stack_view`] for a stack of content seen before: the view built then, shared.
/// A hit asks for the view of the held weapon five times (its attack range, its enchantments, its damage type, its
/// piercing component) and every player of a side with the same kit holds the same one; building a view encodes the whole stack to NBT
/// and then to JSON, so the answer is kept with the stack it came from (`stack_memo`, every field compared).
pub fn stack_view_shared(stack: &crate::items::ItemStack) -> std::sync::Arc<StackView> {
    if let Some(view) = KEPT_VIEWS.with(|kept| kept.borrow().get(stack, |_| true)) {
        return view;
    }
    let view = std::sync::Arc::new(stack_view(stack));
    KEPT_VIEWS.with(|kept| kept.borrow_mut().put(stack, std::sync::Arc::clone(&view)));
    view
}

// ---------------------------------------------------------------------------
// World drawing
// ---------------------------------------------------------------------------

/// The vertex colour a cutout item quad carries. Vanilla's cutout item pipelines test
/// texel alpha before the tint and blend nothing, so the tint's alpha byte (0 for a
/// bare-RGB dye default like BoatLabs' `16777215`, #22148) must not reach Horizon's
/// blended entity pipeline. Translucent quads keep it, as the translucent sheet blends by it.
pub(super) fn cutout_vertex_color(color: u32, translucent: bool) -> u32 {
    if translucent {
        color
    } else {
        color | 0xFF00_0000
    }
}
/// The vertex colour [`WorldSink`] gives a quad of `color` (ARGB) facing `normal`:
/// shaded by `lights` (`None`: unshaded), as ABGR bytes.
pub(super) fn shaded(color: u32, normal: Vec3, lights: Option<(Vec3, Vec3)>) -> u32 {
    scaled(color, lights.map_or(1.0, |l| diffuse(normal, l)))
}
/// `color` (ARGB) at `brightness`, as ABGR bytes.
pub(super) fn scaled(color: u32, brightness: f32) -> u32 {
    let [a, r, g, b] = color.to_be_bytes();
    let c = |v: u8| (f32::from(v) * brightness) as u32;
    u32::from(a) << 24 | c(b) << 16 | c(g) << 8 | c(r)
}
/// LightCoordsUtil.lightCoordsWithEmission, with emission already packed
/// in the block-light byte.
pub(super) fn with_emission(light: u32, emission: u32) -> u32 {
    if (light & 0xff00) < emission {
        (light & 0xff) | emission
    } else {
        light
    }
}

thread_local! {
    /// Whether [`WorldSink`] leaves the level's shading to the shader ([`posed_later`]).
    static POSED_LATER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether this thread's vertices are turned by another pose afterwards ([`posed_later`]).
pub fn is_posed_later() -> bool {
    POSED_LATER.get()
}

/// Runs `draw`, whose vertices are turned by another pose afterwards: a [`WorldSink`]'s quad keeps
/// its own colour and a normal the entity shader lights it by, not a shade baked for the way it
/// faces now.
pub fn posed_later<R>(draw: impl FnOnce() -> R) -> R {
    /// Puts the previous value back, even if `draw` panics.
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            POSED_LATER.set(self.0);
        }
    }
    let _restore = Restore(POSED_LATER.replace(true));
    draw()
}

impl ItemSink for WorldSink<'_> {
    fn quad(&mut self, q: ItemQuad) {
        let color = cutout_vertex_color(shaded(q.color, q.normal, self.lights), q.translucent);
        let light = with_emission(self.light, u32::from(q.light_emission) << 12);
        let glint = if q.foil == Foil::None {
            None
        } else {
            self.glint
        };
        let overlay = match (glint.is_some(), q.translucent) {
            (false, true) => crate::gfx::TRANSLUCENT_ITEM_OVERLAY,
            (false, false) => 0,
            (true, true) => crate::gfx::TRANSLUCENT_GLINT_ITEM_OVERLAY,
            (true, false) => 7,
        };
        // Only plain and foil quads: the translucent sheet's overlays are their own material.
        let oit = if q.oit && matches!(overlay, 0 | 7) {
            crate::gfx::OIT_ENTITY
        } else {
            0
        };
        // The pack's shader lights the quad by its normal and the level's lights, as
        // `minecraft_mix_light` does; entity.wgsl ignores the normal of a baked quad (w 0 or 1).
        let level_lights = |l: (Vec3, Vec3)| {
            l == crate::block_entity_render::diffuse_lights(false)
                || l == crate::block_entity_render::diffuse_lights(true)
        };
        let plain = glint.is_none()
            && overlay == 0
            && self.tier == 0
            && self.lights.is_some_and(level_lights);
        let n = q.normal.normalize_or_zero() * 127.0;
        let n = [n.x, n.y, n.z].map(|c| c.round() as i8);
        let mut normal = if q.cull_back { CULL_BACK } else { [0; 4] };
        let mut color = color;
        let mut layer = overlay | oit | u32::from(self.tier) << 16;
        let mut tag = None;
        if let Some([u0, v0]) = q.entity_sprite.filter(|_| self.core.entity && plain) {
            // As entity.wgsl draws an entity model's quad: unshaded colour, shaded by the
            // normal (w 127, or SHADED_CULL_W when it culls), with its image's origin and a
            // negative v. `entityTranslucent`'s OIT mark would keep it from the pack's pass.
            let [a, r, g, b] = q.color.to_be_bytes();
            color = cutout_vertex_color(u32::from_le_bytes([r, g, b, a]), q.translucent);
            let w = if q.cull_back {
                crate::mesher::SHADED_CULL_W
            } else {
                127
            };
            normal = [n[0], n[1], n[2], w];
            layer = overlay;
            tag = Some([u0, -v0]);
        } else if self.lights.is_some() && is_posed_later() {
            color = cutout_vertex_color(shaded(q.color, q.normal, None), q.translucent);
            let w = if q.cull_back {
                crate::mesher::SHADED_CULL_W
            } else {
                127
            };
            normal = [n[0], n[1], n[2], w];
        } else if self.core.item && plain && oit == 0 && q.entity_sprite.is_none() {
            normal[..3].copy_from_slice(&n);
            let shade = self.lights.map_or(1.0, |l| diffuse(q.normal, l));
            tag = Some([shade, crate::gfx::CORE_ITEM_QUAD]);
        }
        for (i, (p, uv)) in q.pos.iter().zip(q.uv).enumerate() {
            let glint_uv =
                tag.unwrap_or_else(|| glint.map_or([0.0, 0.0], |glint| glint.uv(q.foil_uv[i])));
            self.out.push(Vertex {
                normal,
                pos: p.to_array(),
                uv,
                layer,
                color,
                light,
                glint_uv,
            });
        }
    }
}

/// `ItemEntity.getSpin`.
pub fn item_spin(age_in_ticks: f32, bob_offset: f32) -> f32 {
    age_in_ticks / 20.0 + bob_offset
}
/// `ItemClusterRenderState.getRenderedAmount`.
pub fn rendered_amount(count: u32) -> u32 {
    match count {
        0..=1 => 1,
        2..=16 => 2,
        17..=32 => 3,
        33..=48 => 4,
        _ => 5,
    }
}
/// `ItemEntityRenderer.submitMultipleFromCount`: the poses of each copy of
/// a stack (`seed` is `ItemClusterRenderState.getSeedForItemStack`).
pub fn cluster_poses(state: &ItemRenderState, pose: Mat4, amount: u32, seed: i64) -> Vec<Mat4> {
    if amount == 0 {
        return Vec::new();
    }
    let (lo, hi) = state.bounding_box();
    cluster_poses_with_depth(pose, amount, seed, hi.z - lo.z)
}

/// Maximum number of copies returned by [`rendered_amount`] (vanilla `ItemClusterRenderState`).
pub const MAX_CLUSTER_COPIES: usize = 5;

fn emit_cluster_poses(pose: Mat4, amount: u32, seed: i64, depth: f32, mut emit: impl FnMut(Mat4)) {
    use horizon_core::random::{LegacyRandom, RandomSource};
    if amount == 0 {
        return;
    }
    if depth > 0.0625 {
        emit(pose);
        if amount > 1 {
            let mut random = LegacyRandom::new(seed);
            let mut next = || random.next_float() * 2.0 - 1.0;
            for _ in 1..amount {
                let (x, y, z) = (next() * 0.15, next() * 0.15, next() * 0.15);
                emit(pose * Mat4::from_translation(Vec3::new(x, y, z)));
            }
        }
    } else {
        let offset = depth * 1.5;
        let mut p = pose
            * Mat4::from_translation(Vec3::new(0.0, 0.0, -(offset * (amount - 1) as f32 / 2.0)));
        emit(p);
        if amount > 1 {
            let mut random = LegacyRandom::new(seed);
            let mut next = || random.next_float() * 2.0 - 1.0;
            p *= Mat4::from_translation(Vec3::new(0.0, 0.0, offset));
            for _ in 1..amount {
                let (x, y) = (next() * 0.15 * 0.5, next() * 0.15 * 0.5);
                emit(p * Mat4::from_translation(Vec3::new(x, y, 0.0)));
                p *= Mat4::from_translation(Vec3::new(0.0, 0.0, offset));
            }
        }
    }
}

/// [`cluster_poses`] with the depth of the resolved model's bounding box
/// already computed for this draw (also used to place the stack's bob).
pub fn cluster_poses_with_depth(pose: Mat4, amount: u32, seed: i64, depth: f32) -> Vec<Mat4> {
    let mut out = Vec::with_capacity(amount as usize);
    emit_cluster_poses(pose, amount, seed, depth, |m| out.push(m));
    out
}

/// Stack-allocated [`cluster_poses_with_depth`] for `amount <= MAX_CLUSTER_COPIES` (`0..=5`,
/// covering every output of [`rendered_amount`]). Returns `([Mat4; 5], len)` bit-identically
/// to [`cluster_poses_with_depth`] with zero heap allocation.
pub fn cluster_poses_stack(
    pose: Mat4,
    amount: u32,
    seed: i64,
    depth: f32,
) -> ([Mat4; MAX_CLUSTER_COPIES], usize) {
    let mut out = [Mat4::IDENTITY; MAX_CLUSTER_COPIES];
    let clamped = (amount as usize).min(MAX_CLUSTER_COPIES);
    let mut len = 0usize;
    emit_cluster_poses(pose, clamped as u32, seed, depth, |m| {
        out[len] = m;
        len += 1;
    });
    (out, len)
}

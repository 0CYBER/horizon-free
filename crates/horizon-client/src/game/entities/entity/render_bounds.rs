/// Bounds and identity needed by the render occlusion culler. Moving renderers
/// use interpolated entity bounds; attached entities use their own world bounds.
pub(super) trait RenderEntityBounds {
    fn render_id(&self) -> u32;
    fn render_bounds(&self, alpha: f64) -> Aabb;
    fn render_glowing(&self, game: &Game<'_>) -> bool {
        game.tracked_entity_glowing(self.render_id())
    }
}

impl RenderEntityBounds for Mob {
    fn render_id(&self) -> u32 {
        self.id
    }

    fn render_bounds(&self, alpha: f64) -> Aabb {
        // Keep models with large independent appendages on the old envelope:
        // their tentacles and wings can extend several blocks past the entity
        // dimensions. Equipment and custom rendering bypass this pre-check at
        // the call site.
        let (width, height, _) = self.awake_dims();
        let at = self.presentation_pose().position(alpha as f32);
        if matches!(
            self.species(),
            Species::Guardian | Species::ElderGuardian | Species::Phantom
        ) {
            // The model's root scales its appendages too (the elder guardian
            // uses 2.35), so the margin must grow along with the model.
            let root_scale = self.kind.model.pose[6..]
                .iter()
                .copied()
                .map(f32::abs)
                .fold(1.0, f32::max);
            let radius = width.max(height) * 2.5 + 3.0 * f64::from(root_scale * self.model_scale());
            return Aabb::of_size(at, Vec3::new(radius * 2.0, radius * 2.0, radius * 2.0));
        }

        // Vanilla's ordinary models can rotate their head, limbs and death
        // pose beyond the collision box. This envelope covers those poses while
        // remaining close to the rendered mesh for the common upright mobs.
        // A few quadruped death and riding poses reach several blocks past
        // their standing width. Keep a bounded fallback radius for ordinary
        // models while still shrinking the common pig/zombie envelope below
        // the old five-block radius.
        // The dimensions already include minecraft:scale. Grow the remaining
        // allowance for limbs and pose changes with enlarged models too.
        let scale = f64::from(self.model_scale()).max(1.0);
        let horizontal = (width * 2.0).max(height * 1.5).max(3.5 * scale);
        let vertical = height * 3.0 + 0.5 * scale;
        Aabb::new(
            at.subtract(Vec3::new(horizontal, vertical, horizontal)),
            at.add_vector(Vec3::new(horizontal, vertical, horizontal)),
        )
    }

    /// `Minecraft.shouldEntityAppearGlowing`: a glowing mob, or a player a spectator
    /// highlights, draws behind walls.
    fn render_glowing(&self, game: &Game<'_>) -> bool {
        self.is_currently_glowing() || game.spectator_highlights(&self.kind.id)
    }
}

impl RenderEntityBounds for ArmorStand {
    fn render_id(&self) -> u32 {
        self.id
    }

    fn render_bounds(&self, alpha: f64) -> Aabb {
        let at = self.previous.lerp(self.position, alpha);
        // ArmorStandRenderer poses the limbs, then attaches hand items, head
        // items, armour and folded elytra. Those can extend well beyond the
        // 0.5 x 1.975 collision box (especially raised arms and head banners).
        // This axis-aligned envelope contains every vanilla pose while staying
        // independent of the stand's yaw and partial-tick rotation.
        let scale = if self.small { 0.5 } else { 1.0 } * f64::from(self.scale);
        let equipped = self.equipment.iter().any(Option::is_some);
        let horizontal = if equipped { 2.0 } else { 1.5 * scale };
        let lower = if equipped { -1.0 } else { -0.5 * scale };
        let upper = 3.5 * scale
            + if self.equipment[5].is_some() {
                1.5
            } else {
                0.0
            };
        Aabb::new(
            at.subtract(Vec3::new(horizontal, -lower, horizontal)),
            at.add_vector(Vec3::new(horizontal, upper, horizontal)),
        )
    }
}

impl RenderEntityBounds for ItemEntity {
    fn render_id(&self) -> u32 {
        self.id
    }

    fn render_bounds(&self, alpha: f64) -> Aabb {
        let at = self.previous.lerp(self.position, alpha);
        // DroppedItemRenderer bobs, spins, and fans out up to five item copies.
        // The draw path uses the resolved model's exact posed extents; this
        // fallback envelope also covers the largest vanilla ground item.
        Aabb::new(
            at.subtract(Vec3::new(0.75, 0.1, 0.75)),
            at.add_vector(Vec3::new(0.75, 1.0, 0.75)),
        )
    }
}

impl RenderEntityBounds for Boat {
    fn render_id(&self) -> u32 {
        self.id
    }

    fn render_bounds(&self, alpha: f64) -> Aabb {
        let at = self.previous.lerp(self.position, alpha);
        // The boat model turns with yaw and its animated paddles sweep outside
        // the sized collision box. Hurt and bubble-column rotations are covered
        // by this orientation-independent model envelope.
        Aabb::new(
            at.subtract(Vec3::new(1.75, 0.75, 1.75)),
            at.add_vector(Vec3::new(1.75, 1.5, 1.75)),
        )
    }
}

impl RenderEntityBounds for Minecart {
    fn render_id(&self) -> u32 {
        self.id
    }

    fn render_bounds(&self, alpha: f64) -> Aabb {
        let at = self.previous.lerp(self.position, alpha);
        let offset = self.custom_offset.map_or_else(
            || {
                if self.kind == super::minecarts::CartKind::Hopper {
                    1.0
                } else {
                    6.0
                }
            },
            f64::from,
        );
        let display_shift = 0.75 * (offset - 8.0) / 16.0;
        let display_low = at.y + 0.375 - 0.4 + display_shift;
        let display_high = at.y + 0.375 + 0.4 + display_shift + 0.9;
        Aabb::new(
            Vec3::new(at.x - 1.25, (at.y - 0.5).min(display_low), at.z - 1.25),
            Vec3::new(at.x + 1.25, (at.y + 1.0).max(display_high), at.z + 1.25),
        )
    }
}

fn aabb_from_extents(bounds: ([f64; 3], [f64; 3])) -> Aabb {
    Aabb::new(
        Vec3::new(bounds.0[0], bounds.0[1], bounds.0[2]),
        Vec3::new(bounds.1[0], bounds.1[1], bounds.1[2]),
    )
}

impl RenderEntityBounds for Painting {
    fn render_id(&self) -> u32 {
        self.id
    }

    fn render_bounds(&self, _alpha: f64) -> Aabb {
        aabb_from_extents(self.bounds())
    }
}

impl RenderEntityBounds for ItemFrame {
    fn render_id(&self) -> u32 {
        self.id
    }

    fn render_bounds(&self, _alpha: f64) -> Aabb {
        let (lo, hi) = self.bounds();
        let step = self.step().map(f64::from);
        let center: [f64; 3] = std::array::from_fn(|axis| (lo[axis] + hi[axis]) * 0.5);
        // Maps fill a full block, while the held item projects toward the
        // camera from the frame plane. Include both in the occlusion envelope.
        let half: [f64; 3] = std::array::from_fn(|axis| if step[axis] != 0.0 { 0.75 } else { 0.5 });
        aabb_from_extents((
            std::array::from_fn(|axis| center[axis] - half[axis]),
            std::array::from_fn(|axis| center[axis] + half[axis]),
        ))
    }
}

impl RenderEntityBounds for Cushion {
    fn render_id(&self) -> u32 {
        self.id
    }

    fn render_bounds(&self, _alpha: f64) -> Aabb {
        aabb_from_extents(self.bounds())
    }
}

impl RenderEntityBounds for GeneralRow {
    fn render_id(&self) -> u32 {
        self.id
    }

    fn render_bounds(&self, alpha: f64) -> Aabb {
        let at = self.previous.lerp(self.position, alpha);
        self.render_cull_bounds(at)
    }
}

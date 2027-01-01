//! Mob dimensions, poses, eye heights, name-tag heights, and post-growth position fudging.
use super::*;

impl Mob {
    /// `Entity.refreshDimensions` after growing from `old_w` by `old_h`: the
    /// `entity_size` hook answers for the new size, then, past its first tick,
    /// a small mob whose box grew is moved to a free spot
    /// ([`fudge_position_after_size_change`](Self::fudge_position_after_size_change)).
    /// `AbstractCubeMob.refreshDimensions` puts a cube back where it was.
    pub fn refresh_dimensions_after(&mut self, w: &MobWorld, old_w: f64, old_h: f64) {
        if let Some(host) = w.goal_host {
            host.mob_resized_in_tick(self, w);
        }
        let (new_w, new_h, _) = self.dims();
        let small = new_w <= 4.0 && new_h <= 4.0;
        let cube = matches!(
            self.species(),
            super::super::Species::Slime
                | super::super::Species::MagmaCube
                | super::super::Species::SulfurCube
        );
        if self.age == 0 || self.no_physics || cube || !small || !(new_w > old_w || new_h > old_h) {
            return;
        }
        self.fudge_position_after_size_change(w, old_w, old_h);
    }
    /// `getAttributeValue(SCALE)`: the live map's value, with the worn items' modifiers.
    fn scale_attribute(&self, catalog: &Arc<Catalog>) -> f32 {
        const SCALE: &str = "minecraft:scale";
        let default = self.kind.attributes.get(SCALE).copied().unwrap_or(1.0);
        self.live_attribute(catalog, SCALE, default) as f32
    }
    /// Whether `minecraft:scale` is no longer the one the box was last built with.
    pub fn scale_changed(&self, catalog: &Arc<Catalog>) -> bool {
        let built = if self.extra.model_scale > 0.0 {
            self.extra.model_scale
        } else {
            1.0
        };
        self.scale_attribute(catalog) != built
    }
    /// Takes over a changed `minecraft:scale`, and gives the width and height to grow from. A vex
    /// has `noPhysics` all through its tick (`Vex.tick`), so nothing counts as growth for it.
    pub fn adopt_scale(&mut self, catalog: &Arc<Catalog>) -> Option<(f64, f64)> {
        if self.client_copy || !self.scale_changed(catalog) {
            return None;
        }
        let (old_w, old_h, _) = self.dims();
        self.extra.model_scale = self.scale_attribute(catalog);
        if self.species() == super::super::Species::Vex {
            return Some((f64::INFINITY, f64::INFINITY));
        }
        Some((old_w, old_h))
    }
    /// Whether the mob wears something, or its map still holds modifiers of worn items.
    pub fn has_gear(&self) -> bool {
        !self.extra.equipment.is_empty() || self.extra.live.has_worn()
    }
    /// `LivingEntity.onAttributeUpdated(SCALE)`, from the tick's `refreshDirtyAttributes`:
    /// a changed `minecraft:scale` rebuilds the box (`refreshDimensions`). The map of a mob
    /// [with gear](Self::has_gear) needs its worn modifiers collected first.
    pub fn refresh_scale(&mut self, w: &MobWorld) {
        if let Some((old_w, old_h)) = self.adopt_scale(w.attributes) {
            self.refresh_dimensions_after(w, old_w, old_h);
        }
    }
    /// `Entity.fudgePositionAfterSizeChange` from an `old_w` by `old_h` box:
    /// moves the mob to the free spot nearest its old centre where its box
    /// fits (`findFreePosition`), or failing that, one that fits at the old
    /// height. False when neither is found; the mob stays where it was.
    pub fn fudge_position_after_size_change(
        &mut self,
        w: &MobWorld,
        old_w: f64,
        old_h: f64,
    ) -> bool {
        let (new_w, new_h, _) = self.dims();
        let center = Vec3::new(
            self.position.x,
            self.position.y + old_h / 2.0,
            self.position.z,
        );
        let dw = (new_w - old_w).max(0.0) + 1.0e-6;
        let dh = (new_h - old_h).max(0.0) + 1.0e-6;
        let at = |allowed: Aabb, size_y: f64| free_position(w, allowed, center, new_w, size_y);
        if let Some(p) = at(Aabb::of_size(center, Vec3::new(dw, dh, dw)), new_h) {
            self.set_fudged_position(w, Vec3::new(p.x, p.y - new_h / 2.0, p.z));
            return true;
        }
        if new_w > old_w
            && new_h > old_h
            && let Some(p) = at(Aabb::of_size(center, Vec3::new(dw, 1.0e-6, dw)), old_h)
        {
            self.set_fudged_position(w, Vec3::new(p.x, p.y - old_h / 2.0 + 1.0e-6, p.z));
            return true;
        }
        false
    }
    /// `setPos` of the free spot. `Shulker.setPos` snaps it to the block, and closes the
    /// shell if that is another block.
    fn set_fudged_position(&mut self, w: &MobWorld, at: Vec3) {
        let at = super::super::shulker::server_dismount_pos(self, at);
        if self.species() == super::super::Species::Shulker
            && (at.x.floor() != self.position.x.floor()
                || at.y.floor() != self.position.y.floor()
                || at.z.floor() != self.position.z.floor())
        {
            self.extra.counter = 0;
            self.needs_sync = true;
        }
        teleports::set_pos_with(self, at, w.section_writer.clone());
    }
    pub fn eye_y(&self) -> f64 {
        self.position.y + self.eye_height()
    }
    /// `LivingEntity.getScale`: this living entity's `minecraft:scale`
    /// (`extra.model_scale`, 0 when never set: a client copy takes what the server
    /// sent, a server's mob [`refresh_scale`](Self::refresh_scale)), through the
    /// species' `sanitizeScale` override. Every box, eye height, seat and
    /// shadow radius takes it.
    pub fn model_scale(&self) -> f32 {
        let scale = if self.extra.model_scale > 0.0 {
            self.extra.model_scale
        } else {
            1.0
        };
        match self.species() {
            // HappyGhast.sanitizeScale: min(scale, 1), it never grows.
            super::super::Species::HappyGhast => scale.min(1.0),
            // Shulker.sanitizeScale: min(scale, 3).
            super::super::Species::Shulker => scale.min(3.0),
            _ => scale,
        }
    }
    /// Entity dimensions: the type's, a class's BABY_DIMENSIONS, or the
    /// slime size scaling, in the mob's current pose.
    /// `EntityDimensions` (float width, height and eye height) widened to double.
    /// An `entity_size` answer (`EntityEvent.Size`) replaces them while the mob is still in
    /// the pose and vanilla size it was asked for.
    pub fn dims(&self) -> (f64, f64, f64) {
        let pose = self.pose();
        let vanilla = self.dims_in_pose(pose);
        match self
            .size_answer
            .and_then(|answer| answer.holds(pose, dims_array(vanilla)))
        {
            Some([w, h, e]) => (f64::from(w), f64::from(h), f64::from(e)),
            None => vanilla,
        }
    }
    /// `dims` as vanilla computes them, without an `entity_size` answer: the `newSize`
    /// `EntityEvent.Size` starts from.
    pub fn vanilla_dims(&self) -> [f32; 3] {
        dims_array(self.dims_in_pose(self.pose()))
    }
    /// The pose this mob is in (`Entity.getPose`): for a client copy, its
    /// synched `DATA_POSE` (a player's or mannequin's `synced_pose`, any other
    /// mob's `pose`); on the server, the stance its species keeps in its own
    /// fields — a villager's bed, a camel's sit flag, an avatar's stance — else
    /// the pose id.
    pub fn pose(&self) -> mod_api::Pose {
        if self.client_copy {
            let id = if matches!(&*self.kind.id, "minecraft:player" | "minecraft:mannequin") {
                self.extra.synced_pose
            } else {
                self.extra.pose
            };
            return mod_api::Pose::from_id(i32::from(id));
        }
        if super::super::villager::sleeping(self) {
            return mod_api::Pose::Sleeping;
        }
        if super::super::camel::is_camel(self.kind.species) && super::super::camel::sitting(self) {
            return mod_api::Pose::Sitting;
        }
        if matches!(&*self.kind.id, "minecraft:player" | "minecraft:mannequin") {
            return self.extra.avatar_pose.into();
        }
        mod_api::Pose::from_id(i32::from(self.extra.pose))
    }
    /// `dims` without the sleeping box: a sleeping villager's
    /// `getDimensions(Pose.STANDING)`, whose eye height lays it in the bed
    /// (`LivingEntityRenderer.submit`).
    pub fn awake_dims(&self) -> (f64, f64, f64) {
        self.dims_in_pose(match self.pose() {
            mod_api::Pose::Sleeping => mod_api::Pose::Standing,
            pose => pose,
        })
    }
    /// `Entity.getDimensions(Pose)` of the pose asked for: the species' box
    /// (a player's or mannequin's follows the pose, `Avatar.POSES`; a goat
    /// long-jumping and a camel sitting read it from the pose; the sniffer
    /// digging, the warden emerging, the baby, the slime size, the puffer
    /// fish, the shulker's lid, the salmon's variant and the polar bear's
    /// rear-up read the mob's own state, as their `getDefaultDimensions`
    /// do) times its `minecraft:scale` (`getScale`), width, height and eye
    /// height alike — except fixed boxes: sleeping, dying avatars and
    /// digging/emerging wardens (`EntityDimensions.fixed`).
    pub fn dims_in_pose(&self, pose: mod_api::Pose) -> (f64, f64, f64) {
        if pose == mod_api::Pose::Sleeping {
            return (f64::from(0.2_f32), f64::from(0.2_f32), f64::from(0.2_f32));
        }
        let k = &self.kind;
        let scale = self.model_scale();
        if matches!(&*k.id, "minecraft:player" | "minecraft:mannequin") {
            let d = crate::pose::Dimensions::avatar(pose, scale);
            return (
                f64::from(d.width),
                f64::from(d.height),
                f64::from(d.eye_height),
            );
        }
        let (mut w, mut h, mut e) = (k.width as f32, k.height as f32, k.eye_height as f32);
        // Most mobs have no state-dependent box: an adult at its natural scale, standing, with
        // no slime, phantom or cube size. Their box is the type's, as vanilla's cached
        // `EntityDimensions` is; skip the state checks below on every `bounds` call.
        if pose == mod_api::Pose::Standing
            && scale == 1.0
            && !self.is_baby()
            && self.extra.size <= 0
            && !matches!(
                k.species,
                super::super::Species::Sniffer
                    | super::super::Species::Goat
                    | super::super::Species::Camel
                    | super::super::Species::Warden
                    | super::super::Species::Pufferfish
                    | super::super::Species::Phantom
                    | super::super::Species::Shulker
                    | super::super::Species::Salmon
                    | super::super::Species::PolarBear
            )
        {
            return (f64::from(w), f64::from(h), f64::from(e));
        }
        // Sniffer.DIGGING_DIMENSIONS: 0.4 lower, its eyes at 0.81.
        if k.species == super::super::Species::Sniffer && super::super::sniffer::digging(self) {
            (h, e) = (h - 0.4, 0.81);
        }
        if self.is_baby() {
            match super::super::species::def(k.species).baby {
                super::super::species::Baby::Abs(bw, bh, be) => {
                    (w, h, e) = (bw as f32, bh as f32, be as f32)
                }
                super::super::species::Baby::Scale(s, eye) => {
                    let s = s as f32;
                    (w, h, e) = (w * s, h * s, eye.map_or(e * s, |x| x as f32))
                }
                super::super::species::Baby::None => {}
            }
        }
        // Goat.getDefaultDimensions: a long jump scales the box by 0.7.
        if pose == mod_api::Pose::LongJumping && k.species == super::super::Species::Goat {
            (w, h, e) = (w * 0.7_f32, h * 0.7_f32, e * 0.7_f32);
        }
        // Camel.getDefaultDimensions: a sitting camel is lower.
        if super::super::camel::is_camel(k.species) && pose == mod_api::Pose::Sitting {
            (w, h, e) = super::super::camel::sitting_dims(self.is_baby());
        }
        // Warden.getDefaultDimensions returns fixed dimensions while digging
        // or emerging: EntityDimensions.scale leaves every component alone.
        if k.species == super::super::Species::Warden
            && super::super::warden::digging_or_emerging(self)
        {
            return (f64::from(w), 1.0, f64::from(0.85_f32));
        }
        if self.kind.species == super::super::Species::Pufferfish {
            let s = super::super::aquatic::puff_scale(self.extra.size) as f32;
            (w, h, e) = (w * s, h * s, e * s);
        } else if self.kind.species == super::super::Species::Phantom {
            // Phantom.getDefaultDimensions: 1 + 0.15 per size.
            let s = 1.0 + 0.15 * self.extra.size as f32;
            (w, h, e) = (w * s, h * s, e * s);
        } else if self.extra.size > 0 {
            let s = self.extra.size as f32;
            (w, h, e) = (w * s, h * s, e * s);
        }
        // Shulker.getDefaultDimensions: the last scale, over everything
        // above, is the lid opening upward on a shell attached to the floor.
        if k.species == super::super::Species::Shulker
            && let Some(s) = super::super::shulker::peek_height_scale(self)
        {
            (h, e) = (h * s, e * s);
        }
        // Salmon.getDefaultDimensions: the variant's bounding box scale (small
        // 0.5, medium 1.0, large 1.5) over the whole fish box.
        if k.species == super::super::Species::Salmon {
            let s = super::super::aquatic::salmon_scale(self.extra.variant);
            (w, h, e) = (w * s, h * s, e * s);
        }
        // PolarBear.getDefaultDimensions: the rear-up animation scales the box
        // by (1, 1 + clientSideStandAnimation / 6), so a bear at full height is
        // twice as tall, with its eyes twice as high and the same width.
        if k.species == super::super::Species::PolarBear {
            let f = super::super::polar_bear::stand_box_scale(self);
            (h, e) = (h * f, e * f);
        }
        // `EntityDimensions.scale(getScale())`: width and height by the scale,
        // the eye height by its height factor (the same one).
        (
            f64::from(w * scale),
            f64::from(h * scale),
            f64::from(e * scale),
        )
    }
    pub fn eye_height(&self) -> f64 {
        self.dims().2
    }
    /// `EntityRenderer.getPackedLightCoords` reads the block
    /// `Entity.getLightProbePosition(partialTick)` is in, and a living entity
    /// leaves that as `getEyePosition`: the eye height over
    /// `getPosition(partialTick)`, the position the frame draws, not this
    /// tick's. A mob walking across a cell boundary is drawn lit by the cell it
    /// is drawn in.
    pub fn light_probe(&self, partial: f64) -> [i32; 3] {
        self.presentation_pose()
            .eye_probe_cell(self.eye_height(), partial as f32)
    }
    /// The client copy's last tick, not the packet codec's base or the destination
    /// of its stepped interpolation. Spawn and snap already set both ends alike;
    /// borrowing them leaves no history to carry across an entity ID replacement.
    pub fn presentation_pose(&self) -> PresentationPose<'_> {
        PresentationPose {
            previous: &self.previous,
            current: &self.position,
        }
    }
    pub fn width(&self) -> f32 {
        self.dims().0 as f32
    }
    pub fn height(&self) -> f32 {
        self.dims().1 as f32
    }
    /// `EntityAttachment.NAME_TAG` of the current pose, before
    /// `SubmitNodeCollector.submitNameTag` lifts it 0.5: the box height
    /// (`EntityAttachment.Fallback.AT_HEIGHT`), unless the type attaches the
    /// tag elsewhere, scaled like the box (`EntityDimensions.scale`).
    pub fn name_tag_height(&self) -> f64 {
        if self.kind.species == super::super::Species::Sniffer {
            // `EntityTypes.SNIFFER`: `.nameTagOffset(2.05F)` over a 1.75 box.
            // `Sniffer.DIGGING_DIMENSIONS` is built without the attachment, so
            // a digging sniffer falls back to its 1.75 - 0.4 box.
            let height = if super::super::sniffer::digging(self) {
                1.75_f32 - 0.4
            } else {
                2.05_f32
            };
            // `getAgeScale()` (a baby sniffer is `Baby::Scale(0.5)`), then
            // `getScale()`; `EntityAttachments.scale` multiplies the point in
            // `Vec3`'s doubles, so these are double products.
            let age = match super::super::species::def(self.kind.species).baby {
                super::super::species::Baby::Scale(s, _) if self.is_baby() => s as f32,
                _ => 1.0,
            };
            f64::from(height) * f64::from(age) * f64::from(self.model_scale())
        } else {
            f64::from(self.height())
        }
    }
    /// `Entity.saveWithoutId`'s `CustomName`: the whole component as
    /// `ComponentSerialization.CODEC` writes it (a name tag's `custom_name`
    /// keeps its colour), else the plain text. `None` without a name.
    pub fn custom_name_tag(&self) -> Option<horizon_core::nbt::Tag> {
        let name = self.custom_name.as_ref()?;
        Some(match &self.custom_name_text {
            Some(text) => crate::scoreboard::component_tag(&text.component()),
            None => horizon_core::nbt::Tag::String(name.as_str().into()),
        })
    }
    /// Whether the save's `CustomName` is not this mob's name, style included:
    /// a rename to the same text with another colour still changes it.
    pub fn custom_name_changed(&self, saved: Option<&horizon_core::nbt::Tag>) -> bool {
        match (&self.custom_name_text, saved) {
            (Some(current), Some(saved)) => crate::entity_nbt::name_text(saved) != *current,
            (Some(_), None) => true,
            // A plain name with no component (a mod's) still compares as text.
            (None, _) => {
                saved
                    .map(crate::entity_nbt::name_text)
                    .map(|text| text.plain())
                    != self.custom_name
            }
        }
    }
    /// `AgeableMob.isBaby`: `canBeABaby() && getAge() < 0`, or a content type
    /// with `baby: true`, which is always a baby whatever its age. The age
    /// alone is not enough — a frog, a parrot, a zombie nautilus, a camel
    /// husk, a slime, a magma cube, a piglin brute, a tadpole, or anything that
    /// is not an `AgeableMob` at all is an adult whatever `Age` says, so its
    /// box, voice, breeding, growth, drops and goals stay an adult's — unless
    /// the type is always a baby.
    pub fn is_baby(&self) -> bool {
        self.kind.always_baby
            || (self.extra.age < 0 && super::super::species::can_be_a_baby(self.kind.species))
    }
}

/// `CollisionGetter.findFreePosition`: within `allowed`, the point nearest
/// `preferred` at which a box of the size, centred there, meets no block.
fn free_position(
    w: &MobWorld,
    allowed: Aabb,
    preferred: Vec3,
    size_x: f64,
    size_y: f64,
) -> Option<Vec3> {
    use horizon_core::geometry::{ShapeOp, VoxelShape};
    let allowed_shape = VoxelShape::from_box(allowed).ok()?;
    if allowed_shape.is_empty() {
        return None;
    }
    let half = Vec3::new(size_x / 2.0, size_y / 2.0, size_x / 2.0);
    let area = allowed.inflate(half);
    let (lo, hi) = (area.min_position(), area.max_position());
    let mut collisions = VoxelShape::empty();
    // getBlockCollisions: the block shapes that reach into the area.
    for x in (lo.x - 1.0e-7).floor_i32() - 1..=(hi.x + 1.0e-7).floor_i32() + 1 {
        for y in (lo.y - 1.0e-7).floor_i32() - 1..=(hi.y + 1.0e-7).floor_i32() + 1 {
            for z in (lo.z - 1.0e-7).floor_i32() - 1..=(hi.z + 1.0e-7).floor_i32() + 1 {
                let boxes = w.block_collision_boxes(x, y, z);
                let touches = boxes.iter().any(|b| {
                    let (a, c) = (b.min_position(), b.max_position());
                    a.x < hi.x && c.x > lo.x && a.y < hi.y && c.y > lo.y && a.z < hi.z && c.z > lo.z
                });
                // CollisionGetter.findFreePosition: a block shape whose bounds
                // lie outside the world border is dropped before it is
                // inflated, so it cannot push the mob to another spot.
                let shape_bounds = boxes.iter().fold(None::<(Vec3, Vec3)>, |acc, b| {
                    let (a, c) = (b.min_position(), b.max_position());
                    Some(match acc {
                        None => (a, c),
                        Some((lo, hi)) => (
                            Vec3::new(lo.x.min(a.x), lo.y.min(a.y), lo.z.min(a.z)),
                            Vec3::new(hi.x.max(c.x), hi.y.max(c.y), hi.z.max(c.z)),
                        ),
                    })
                });
                let within_border = match (w.border, shape_bounds) {
                    (None, _) => true,
                    (Some(_), None) => true,
                    (Some(border), Some((lo, hi))) => {
                        let inset = f64::from(1.0e-5_f32);
                        border.is_within_bounds(lo.x, lo.z, 0.0)
                            && border.is_within_bounds(hi.x - inset, hi.z - inset, 0.0)
                    }
                };
                if !touches || !within_border {
                    continue;
                }
                for b in boxes {
                    let grown = VoxelShape::from_box(b.inflate(half)).ok()?;
                    collisions = collisions.join(&grown, ShapeOp::OR).ok()?;
                }
            }
        }
    }
    let free = allowed_shape.join(&collisions, ShapeOp::ONLY_FIRST).ok()?;
    free.closest_point(preferred)
}

/// A mob's feet, sampled either by a frame or by a tick consumer.
#[derive(Clone, Copy)]
pub struct PresentationPose<'a> {
    pub(super) previous: &'a Vec3,
    pub(super) current: &'a Vec3,
}

impl PresentationPose<'_> {
    /// `ProjectileUtil.getEntityHitResult` and `LivingEntity.tickEffects` use
    /// the current box. Read the endpoint exactly, without even a lerp at 1.
    #[inline]
    pub fn current(self) -> Vec3 {
        *self.current
    }

    /// `Entity.getPosition`: the partial tick is a float, the coordinates doubles.
    #[inline]
    pub fn position(self, partial: f32) -> Vec3 {
        self.previous.lerp(self.current(), f64::from(partial))
    }

    /// `EntityRenderer.extractRenderState`: world space, before renderer offsets.
    #[inline]
    pub fn feet(self, partial: f32) -> glam::DVec3 {
        glam::DVec3::from_array(self.position(partial).components())
    }

    /// `Entity.getEyePosition(partialTick)` as the cell the renderer lights an
    /// entity from (`EntityRenderer.getPackedLightCoords`).
    pub(super) fn eye_probe_cell(self, eye_height: f64, partial: f32) -> [i32; 3] {
        let at = self.position(partial);
        [
            at.x.floor_i32(),
            (at.y + eye_height).floor_i32(),
            at.z.floor_i32(),
        ]
    }
}

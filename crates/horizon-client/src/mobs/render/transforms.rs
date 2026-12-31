use super::*;

impl crate::mobs::MobType {
    /// The main model layer key without the namespace.
    pub fn model_key(&self) -> String {
        self.model_name().to_owned()
    }
    /// `model_key` without the copy.
    pub fn model_name(&self) -> &'static str {
        crate::mobs::species::def(self.species).model
    }
}

/// `EntityRenderer.extractRenderState` samples the world at the interpolated
/// feet. `EntityRenderDispatcher.submit` then translates the model and its
/// effects together, without moving the light probe or the entity's hitbox.
pub struct MobFrame {
    pub feet: glam::DVec3,
    pub(crate) offset: glam::DVec3,
}

impl MobFrame {
    pub fn origin(&self, camera: glam::DVec3) -> glam::DVec3 {
        self.feet - camera + self.offset
    }
}

impl Mob {
    pub fn render_pose(&self, partial: f32) -> MobFrame {
        let offset = match self.species() {
            Species::Enderman if self.extra.flag => enderman_render_offset(self, partial),
            Species::Shulker => crate::mobs::shulker::render_offset(self, partial),
            _ => glam::DVec3::ZERO,
        };
        MobFrame {
            feet: self.presentation_pose().feet(partial),
            offset,
        }
    }
}

/// The mob's root transform (LivingEntityRenderer.submit + setupRotations).
pub fn base_transform(m: &Mob, alpha: f32, camera: glam::DVec3) -> glam::Mat4 {
    let p = m.render_pose(alpha).origin(camera);
    base_transform_at(m, alpha, glam::Mat4::from_translation(p.as_vec3()))
}
/// `EndermanRenderer.getRenderOffset`: a creepy (angry) enderman is moved by
/// a gaussian 0.02 blocks sideways in x and z every frame. Vanilla draws from
/// the renderer's own random; this one is seeded by the mob and the frame's
/// age, so the body, its carried block and its eyes agree within a frame.
pub(super) fn enderman_render_offset(m: &Mob, alpha: f32) -> glam::DVec3 {
    use horizon_core::random::{LegacyRandom, RandomSource};
    let frame = (m.age as f32 + alpha).to_bits();
    let mut random = LegacyRandom::new((i64::from(m.id) << 32) ^ i64::from(frame));
    // `0.02 * state.scale`.
    let d = 0.02 * f64::from(m.model_scale());
    let x = random.next_gaussian() * d;
    let z = random.next_gaussian() * d;
    glam::DVec3::new(x, 0.0, z)
}
/// A content type with `baby: true` copying a species with no baby model of its
/// own (`Baby::None`, such as a creeper or skeleton) draws its template's
/// adult model at the species' baby scale (`getAgeScale`). Natural baby models
/// already carry their baby geometry, and sulfur cubes use `Baby::None` for
/// their box while their renderer selects the small baby model and size, so
/// they keep their own transform.
pub(super) fn builtin_age_scale(m: &Mob) -> f32 {
    if m.kind.always_baby
        && m.species() != Species::SulfurCube
        && matches!(
            crate::mobs::species::def(m.species()).baby,
            crate::mobs::species::Baby::None
        )
    {
        m.kind.baby_scale as f32
    } else {
        1.0
    }
}
/// `base_transform` from a pose of the entity's origin (`EntityRenderDispatcher.submit`
/// under a pose stack, as `SpawnerRenderer` draws the mob inside a spawner).
pub fn base_transform_at(m: &Mob, alpha: f32, origin: glam::Mat4) -> glam::Mat4 {
    let mut body = anim::body_rot(m, alpha);
    if shaking(m) {
        // LivingEntityRenderer.setupRotations: a rapid wobble.
        let ticks = (m.age as f32 + alpha).floor();
        body += (f64::from(ticks * 3.25).cos() * std::f64::consts::PI * 0.4) as f32;
    }
    // `state.hasPose(Pose.SLEEPING)`: a villager in its bed, or a player or
    // mannequin whose pose is sleeping, a bed under it or not.
    let asleep = if avatar(m) {
        m.extra.avatar_pose == crate::pose::Pose::Sleeping
    } else {
        m.species() == Species::Villager && crate::mobs::villager::sleeping(m)
    };
    // With no bed orientation a sleeper lies the way its body faces, and
    // `submit` moves it toward no pillow.
    let sleep = asleep.then(|| crate::mobs::villager::sleep_pose(m).unwrap_or((body, [0.0, 0.0])));
    // `LivingEntityRenderer.submit` moves a sleeper toward the pillow before
    // it scales the model, so the bed offset is not scaled and the pose after
    // it is. Keep the two apart.
    let (sleep_offset, rotation) = match sleep {
        Some((angle, step)) => {
            // The eye height of the standing pose (LivingEntityRenderer
            // extracts `getEyeHeight(Pose.STANDING)` for a bed).
            let eye = if avatar(m) {
                // `getEyeHeight(Pose.STANDING)` on an avatar is the standing
                // box's eye height, `minecraft:scale` included.
                m.kind.eye_height as f32 * m.model_scale()
            } else {
                m.awake_dims().2 as f32
            };
            let head = eye - 0.1;
            (
                glam::Mat4::from_translation(glam::Vec3::new(
                    -step[0] * head,
                    0.0,
                    -step[1] * head,
                )),
                // setupRotations for Pose.SLEEPING: the death roll and
                // Riptide's spin come first, and neither lays the sleeper
                // down or turns it by its body yaw.
                if m.death_time > 0 || m.extra.auto_spin_attack {
                    glam::Mat4::IDENTITY
                } else {
                    glam::Mat4::from_rotation_y(angle.to_radians())
                        * glam::Mat4::from_rotation_z(90.0_f32.to_radians())
                        * glam::Mat4::from_rotation_y(270.0_f32.to_radians())
                },
            )
        }
        None => (
            glam::Mat4::IDENTITY,
            crate::mobs::aquatic::rotations(m, alpha, body)
                .unwrap_or_else(|| glam::Mat4::from_rotation_y((180.0 - body).to_radians())),
        ),
    };
    // `LivingEntityRenderer.submit`: `poseStack.scale(state.scale, ...)` for
    // every living entity, after the sleeping offset and before
    // setupRotations, so a pose translation scales with the model but the bed
    // it lies in does not.
    let age_scale = builtin_age_scale(m);
    let mut base = origin
        * sleep_offset
        * glam::Mat4::from_scale(glam::Vec3::splat(m.model_scale() * age_scale))
        * pufferfish_bob(m, alpha)
        * rotation;
    if m.death_time > 0 && !crate::mobs::creaking::tearing_down(m) {
        let f = ((m.death_time as f32 + alpha - 1.0) / 20.0 * 1.6)
            .sqrt()
            .min(1.0);
        base *= glam::Mat4::from_rotation_z(f * flip_degrees(m).to_radians());
    } else if m.extra.auto_spin_attack {
        // Riptide: lying along the look direction, spinning 75 degrees a tick.
        let pitch = m.previous_head_pitch + (m.head_pitch - m.previous_head_pitch) * alpha;
        base *= glam::Mat4::from_rotation_x((-90.0 - pitch).to_radians())
            * glam::Mat4::from_rotation_y(((m.age as f32 + alpha) * -75.0).to_radians());
    } else if anim::upside_down(m) && m.pose() != mod_api::Pose::Sleeping {
        // `setupRotations`: translate `(boundingBoxHeight + 0.1F) / scale` (the stack is
        // already scaled and `height()` is scaled, so the world lift stays `height() + 0.1`),
        // then 180 around Z. Sleeping is checked first in vanilla, so sleepers never flip.
        let lift = (m.height() + 0.1) / (m.model_scale() * age_scale);
        base *= glam::Mat4::from_translation(glam::Vec3::new(0.0, lift, 0.0))
            * glam::Mat4::from_rotation_z(PI);
    }
    // IronGolemRenderer.setupRotations, after LivingEntityRenderer's: the body
    // tilts side to side while it walks.
    if m.species() == Species::IronGolem {
        let s = anim::state(m, alpha);
        if s.speed >= 0.01 {
            let wp = s.pos + 6.0;
            let triangle_wave = ((wp % 13.0 - 6.5).abs() - 3.25) / 3.25;
            base *= glam::Mat4::from_rotation_z((6.5 * triangle_wave).to_radians());
        }
    }
    // AvatarRenderer.setupRotations, after LivingEntityRenderer's.
    if m.extra.fall_flying {
        let ticks = m.extra.fall_fly_ticks as f32 + alpha;
        let scale = (ticks * ticks / 100.0).min(1.0);
        let pitch = m.previous_head_pitch + (m.head_pitch - m.previous_head_pitch) * alpha;
        if !m.extra.auto_spin_attack {
            base *= glam::Mat4::from_rotation_x((scale * (-90.0 - pitch)).to_radians());
        }
        let yaw = m.previous_head_yaw + wrap(m.head_yaw - m.previous_head_yaw) * alpha;
        let (look_x, look_z) = (-(yaw.to_radians()).msin(), (yaw.to_radians()).mcos());
        let v = m.extra.previous_velocity.lerp(m.velocity, f64::from(alpha));
        let view_scale = (pitch.to_radians()).mcos();
        let (look_x, look_z) = (look_x * view_scale, look_z * view_scale);
        let view_length = f64::from(look_x * look_x + look_z * look_z);
        let speed = v.x * v.x + v.z * v.z;
        if speed > f64::from(1.0e-5f32) && view_length > f64::from(1.0e-5f32) {
            let dot =
                (v.x * f64::from(look_x) + v.z * f64::from(look_z)) / (speed * view_length).sqrt();
            let sign = (v.x * f64::from(look_z) - v.z * f64::from(look_x)).signum();
            base *= glam::Mat4::from_rotation_y(
                (sign * horizon_core::jmath::acos(dot.abs().min(1.0))) as f32,
            );
        }
    } else if m.species() == Species::Drowned {
        // DrownedRenderer.setupRotations: tip toward the look pitch about
        // the middle of the box while swimming.
        let amount = m.extra.swim.amount(alpha);
        if amount > 0.0 {
            let pitch = m.previous_head_pitch + (m.head_pitch - m.previous_head_pitch) * alpha;
            let middle = glam::Vec3::new(0.0, m.height() / 2.0, 0.0);
            base *= glam::Mat4::from_translation(middle)
                * glam::Mat4::from_rotation_x((amount * (-10.0 - pitch)).to_radians())
                * glam::Mat4::from_translation(-middle);
        }
    } else if m.extra.swim.amount(alpha) > 0.0 {
        // AvatarRenderer.setupRotations: tip forward with the swim amount,
        // following the pitch in water, then lie along the swimming box.
        let amount = m.extra.swim.amount(alpha);
        let pitch = m.previous_head_pitch + (m.head_pitch - m.previous_head_pitch) * alpha;
        let target = if m.extra.swim.in_water {
            -90.0 - pitch
        } else {
            -90.0
        };
        base *= glam::Mat4::from_rotation_x((amount * target).to_radians());
        if m.extra.swim.visually {
            base *= glam::Mat4::from_translation(glam::Vec3::new(0.0, -1.0, 0.3));
        }
    }
    base *= species_rotations(m, alpha);
    base *= glam::Mat4::from_scale(glam::Vec3::new(-1.0, -1.0, 1.0));
    base *= species_scale(m, alpha);
    if let Some(root) = m.mod_pose.as_ref().and_then(|p| p.root) {
        base *= mod_root(root);
    }
    base * glam::Mat4::from_translation(glam::Vec3::new(0.0, -1.501, 0.0))
}
/// A mod's move, turn and scale of the whole model (`ModPose::root`), laid under the model after
/// its scale as PlayerAnimationLibrary's `LivingEntityRendererMixin.doBodyTransform` does: turned
/// and scaled about the middle of the body, 12 pixels (0.75 blocks of this flipped frame) above
/// the feet, then moved by the offset.
pub(super) fn mod_root(r: [f32; 9]) -> glam::Mat4 {
    let middle = glam::Vec3::new(0.0, 0.75, 0.0);
    glam::Mat4::from_translation(glam::Vec3::new(r[0], r[1], r[2]) / 16.0 - middle)
        * glam::Mat4::from_quat(glam::Quat::from_euler(
            glam::EulerRot::ZYX,
            r[5],
            r[4],
            r[3],
        ))
        * glam::Mat4::from_scale(glam::Vec3::new(r[6], r[7], r[8]))
        * glam::Mat4::from_translation(middle)
}
/// `PufferfishRenderer.setupRotations`: `translate(0, cos(ageInTicks * 0.05) * 0.08, 0)`
/// before the usual rotations, so a pufferfish bobs up and down.
pub(super) fn pufferfish_bob(m: &Mob, alpha: f32) -> glam::Mat4 {
    if m.species() != Species::Pufferfish {
        return glam::Mat4::IDENTITY;
    }
    glam::Mat4::from_translation(glam::Vec3::new(
        0.0,
        pufferfish_bob_y(m.age as f32 + alpha),
        0.0,
    ))
}
pub(super) fn pufferfish_bob_y(age_in_ticks: f32) -> f32 {
    (age_in_ticks * 0.05).mcos() * 0.08
}
/// `LivingEntityRenderer.isShaking`: a fully frozen mob (the skeleton's own
/// `isShaking` is its stray conversion only), converting zombies, piglins
/// and hoglins, a zombie villager being cured and a cold strider.
pub(super) fn shaking(m: &Mob) -> bool {
    if m.is_fully_frozen() && m.species() != Species::Skeleton {
        return true;
    }
    match m.species() {
        Species::Strider => crate::mobs::strider::suffocating(m),
        Species::ZombieVillager => crate::mobs::zombie_villager::is_converting(m),
        Species::Skeleton => m.extra.counter2 > 0,
        Species::Piglin | Species::PiglinBrute | Species::Hoglin => {
            !m.extra.flag2 && m.extra.counter2 > 0
        }
        _ => crate::mobs::undead::shivering(m),
    }
}
pub(super) fn flip_degrees(m: &Mob) -> f32 {
    match m.species() {
        Species::Spider | Species::CaveSpider | Species::Silverfish | Species::Endermite => 180.0,
        _ => 90.0,
    }
}
pub(super) fn species_rotations(m: &Mob, alpha: f32) -> glam::Mat4 {
    match m.species() {
        Species::Cat => crate::mobs::tame::cat_rotations(m, alpha),
        Species::Panda => crate::mobs::panda::rotations(m, alpha),
        Species::Shulker => crate::mobs::shulker::rotations(m),
        // FoxRenderer.setupRotations: the body follows a pounce's pitch.
        Species::Fox
            if crate::mobs::fox::flag(
                m,
                crate::mobs::fox::POUNCING | crate::mobs::fox::FACEPLANTED,
            ) =>
        {
            let pitch = m.previous_head_pitch + (m.head_pitch - m.previous_head_pitch) * alpha;
            glam::Mat4::from_rotation_x((-pitch).to_radians())
        }
        // PhantomRenderer.setupRotations: the body follows its pitch.
        Species::Phantom => {
            let pitch = m.previous_head_pitch + (m.head_pitch - m.previous_head_pitch) * alpha;
            glam::Mat4::from_rotation_x(pitch.to_radians())
        }
        _ => glam::Mat4::IDENTITY,
    }
}
/// Creeper.getSwelling: the fuse's progress, past 1 in its last two ticks.
pub fn creeper_swelling(m: &Mob, alpha: f32) -> f32 {
    (m.previous_swell as f32 + alpha * (m.swell - m.previous_swell) as f32)
        / (m.max_swell - 2) as f32
}
/// LivingEntityRenderer.getOverlayCoords for the body: the hurt red, or a
/// swelling creeper's white flash. Layers take the red only (progress 0).
pub(super) fn body_overlay(m: &Mob, alpha: f32) -> u32 {
    let white = if m.species() == Species::Creeper {
        crate::overlay::creeper_progress(creeper_swelling(m, alpha))
    } else {
        0.0
    };
    crate::overlay::living(white, red_overlay(m))
}
/// LivingEntityRenderState.hasRedOverlay: hurt or dying (not a creaking
/// tearing down).
pub fn red_overlay(m: &Mob) -> bool {
    m.hurt_time > 0 || (m.death_time > 0 && !crate::mobs::creaking::tearing_down(m))
}
pub(super) fn species_scale(m: &Mob, alpha: f32) -> glam::Mat4 {
    if avatar(m) {
        // AvatarRenderer.scale, shared by the inventory and world renderer.
        // The entity's own `scale` is `LivingEntityRenderer.submit`'s, applied
        // by `base_transform_at` before setupRotations.
        return glam::Mat4::from_scale(glam::Vec3::splat(0.9375));
    }
    match m.species() {
        Species::Wither => {
            glam::Mat4::from_scale(glam::Vec3::splat(crate::mobs::wither::scale(m, alpha)))
        }
        Species::Creeper => {
            // CreeperRenderer.scale: swelling with a wobble.
            let g = creeper_swelling(m, alpha);
            let wobble = 1.0 + (g * 100.0).msin() * g * 0.01;
            let s = g.clamp(0.0, 1.0);
            let s4 = s * s * s * s;
            let xz = (1.0 + s4 * 0.4) * wobble;
            let y = (1.0 + s4 * 0.1) / wobble;
            glam::Mat4::from_scale(glam::Vec3::new(xz, y, xz))
        }
        Species::Slime | Species::MagmaCube => crate::mobs::cube::scale(m, alpha),
        Species::SulfurCube => crate::mobs::sulfur_cube::scale(m, alpha),
        Species::Phantom => {
            // PhantomRenderer.scale: 15% bigger per size, and the model moved
            // down to the box (it is modelled 1.3125 blocks above the feet).
            let s = 1.0 + 0.15 * m.extra.size as f32;
            glam::Mat4::from_scale(glam::Vec3::splat(s))
                * glam::Mat4::from_translation(glam::Vec3::new(0.0, 1.3125, 0.1875))
        }
        _ => glam::Mat4::IDENTITY,
    }
}

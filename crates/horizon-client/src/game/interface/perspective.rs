//! The camera type (`CameraType`: first person, third person behind and
//! in front, cycled by F5), the detached camera (`Camera.setup` with
//! `getMaxZoom`), and the local player drawn as a model: in third person
//! and in the inventory (`InventoryScreen.extractEntityInInventoryFollowsMouse`).
use super::{Game, Screen, native_mob_draw::PlayerRender, shoulders::shoulder_variants};
use crate::game::crossbow::DEFAULT_CROSSBOW_CHARGE_TICKS;
use horizon_client::{
    blocks::BlockFacts,
    camera::{CameraEntity, CameraType, LivingCamera, lerp, lerp_d},
    collisions::SceneCollisions,
};
use horizon_client::{
    entities::nameplate::NameplateDistances,
    hud::HudBatch,
    mobs::{Mob, VisualShape},
    pose::Pose,
};
use horizon_core::{
    geometry::{Aabb, ShapeOp, Vec3, VoxelShape},
    position::BlockPos,
};
use horizon_world::{
    collision_context::{CollisionContext, CollisionEntity, CollisionItem},
    entity_obstruction::EntityIdentity,
    registry::BlockStateId,
    world_ray::{RayBlockMode, RayFluidMode, RayWorld, clip_world},
};
use mod_api::Hand;
use std::io;
#[cfg(test)]
use std::sync::Arc;

pub(super) use horizon_client_gameplay::perspective::{
    body_visible, body_visible_in_view, emit_preview, entity_in_ui_shade, entity_light_block,
    has_wings_layer, outline_offset, own_glowing, own_invisible, player_model_positions,
    player_preview_quads, player_preview_quads_no_cull, player_type, player_type_with_document,
    player_walk_distance, preview_glint_quads, ray_shape_from_boxes, rope_old_after_turn,
    server_player_type, shadow_pass_takes_own_model, turn_rotation, wrap,
};

pub(super) fn ray_interaction_shape(
    registry: &horizon_world::registry::BlockRegistry,
    state: BlockStateId,
) -> io::Result<VoxelShape> {
    let state = registry
        .state(state)
        .ok_or_else(|| io::Error::other("unknown block state"))?;
    ray_shape_from_boxes(&super::interaction_shapes::boxes(
        &state.name,
        state.properties.get("facing").map(String::as_str),
    ))
}

/// `Level.clip` with `ClipContext.Block.VISUAL` and no fluids:
/// `BlockBehaviour.getVisualShape` is the collision shape except for the
/// blocks that override it.
struct VisualRays<'a, 'r> {
    inner: super::explosion::ColliderRays<'a, 'r>,
    facts: &'a BlockFacts,
}
impl RayWorld for VisualRays<'_, '_> {
    type Error = io::Error;
    type Block = BlockStateId;
    type Fluid = ();
    fn block_state(&mut self, p: BlockPos) -> io::Result<BlockStateId> {
        self.inner.block_state(p)
    }
    fn fluid_state(&mut self, _: BlockPos) -> io::Result<()> {
        Ok(())
    }
    fn block_shape(
        &mut self,
        state: BlockStateId,
        p: BlockPos,
        _: RayBlockMode,
    ) -> io::Result<VoxelShape> {
        match horizon_client::mobs::visual_shape(self.facts, state) {
            VisualShape::Empty => return Ok(VoxelShape::empty()),
            VisualShape::Block => return Ok(VoxelShape::block()),
            VisualShape::Outline(boxes) => {
                let mut shape = VoxelShape::empty();
                for b in boxes {
                    let b = b.map(f64::from);
                    let part = VoxelShape::from_box(Aabb::new(
                        Vec3::new(b[0], b[1], b[2]),
                        Vec3::new(b[3], b[4], b[5]),
                    ))
                    .map_err(|e| io::Error::other(format!("{e:?}")))?;
                    shape = shape
                        .join(&part, ShapeOp::OR)
                        .map_err(|e| io::Error::other(format!("{e:?}")))?;
                }
                return Ok(shape);
            }
            VisualShape::Collision => {}
        }
        self.inner.block_shape(state, p, RayBlockMode::Collider)
    }
    fn interaction_shape(&mut self, state: BlockStateId, p: BlockPos) -> io::Result<VoxelShape> {
        self.inner.interaction_shape(state, p)
    }
    fn fluid_is_source(&mut self, _: ()) -> io::Result<bool> {
        Ok(false)
    }
    fn fluid_is_empty(&mut self, _: ()) -> io::Result<bool> {
        Ok(true)
    }
    fn fluid_is_water(&mut self, _: ()) -> io::Result<bool> {
        Ok(false)
    }
    fn fluid_shape(&mut self, _: (), _: BlockPos) -> io::Result<VoxelShape> {
        Ok(VoxelShape::empty())
    }
}

/// What sets the body's yaw of a player riding something (`Game::ridden_body`).
#[derive(Clone, Copy)]
enum RiddenBody {
    /// The boat's yaw.
    Boat(f32),
    /// The living vehicle's render samples and whether it also turns the rider.
    Living(u32, f32, f32, bool),
}

impl Game<'_> {
    /// `key.togglePerspective`: the next camera type, as a mod's `camera_type_cycle` leaves it.
    pub(super) fn cycle_camera(&mut self) {
        self.apply_requested_camera_type();
        let previous = self.camera_type;
        let mut next = previous.cycle();
        self.native_camera_type_cycle(previous, &mut next);
        self.apply_camera_type(next);
    }
    /// `Options.setCameraType`, then `Minecraft.handleKeybinds`' check: the chain
    /// follows the first-person view.
    pub(super) fn apply_camera_type(&mut self, camera_type: CameraType) {
        self.requested_camera_type.take();
        let previous = self.camera_type;
        self.camera_type = camera_type;
        if previous.is_first_person() != camera_type.is_first_person() {
            self.check_entity_post_effect(camera_type.is_first_person());
        }
    }
    /// Apply the last shared-host request through the same path as F5.
    pub(super) fn apply_requested_camera_type(&mut self) -> bool {
        let Some(camera_type) = self.requested_camera_type.take() else {
            return false;
        };
        let changed = self.camera_type != camera_type;
        self.apply_camera_type(camera_type);
        changed
    }
    /// `Camera.update` (`alignWithEntity` and `getMaxZoom`): the
    /// interpolated eye, or a point up to the camera distance behind (or in
    /// front of) it, pulled in where visual shapes are in the way. Returns the
    /// position, yaw and pitch to render from.
    pub(super) fn camera_view(&mut self, partial: f32) -> Option<(glam::DVec3, f32, f32)> {
        // Minecraft.cameraEntity: a server's spectator camera on a mob or
        // another player.
        let (entity, descending, entity_kind) = match self.spectated_camera_snapshot() {
            Some(e) => (
                e,
                false,
                horizon_world::collision_context::EntityContextKind::Living,
            ),
            None => {
                let mut entity = self.player_camera_entity()?;
                if let Some(position) = self.remote_minecart_rider_position(partial) {
                    // Already evaluated at partial: do not linearly interpolate
                    // between tick endpoints across a corner a second time.
                    entity.position = position;
                    entity.previous = position;
                }
                (
                    entity,
                    self.player.as_ref()?.shift_key_down,
                    horizon_world::collision_context::EntityContextKind::Player,
                )
            }
        };
        let mut view = self.view;
        let pull = self.hooks_camera_distance(partial);
        let kind = self.camera_type;

        let context = CollisionContext::for_entity(
            CollisionEntity {
                identity: EntityIdentity(0),
                kind: entity_kind,
                y: entity.position[1],
                descending,
                main_hand: Some(CollisionItem::EMPTY),
            },
            false,
        );
        let mut rays = VisualRays {
            inner: super::explosion::ColliderRays {
                scene: SceneCollisions {
                    world: &self.world,
                    binding: self.collision,
                    subject: None,
                },
                context,
                clip_data: None,
            },
            facts: self.res.facts(),
        };
        // `Camera.update`: the field of view is calculated and stored and
        // the projection set up at the window size before aligning, as
        // `getMaxZoom`'s near plane reads both. The fluid is taken at the
        // eye; the rendered field of view still comes from `fov_degrees`
        // at the aligned camera.
        let eye = [
            lerp_d(f64::from(partial), entity.previous[0], entity.position[0]),
            lerp_d(f64::from(partial), entity.previous[1], entity.position[1])
                + f64::from(lerp(partial, view.eye_height_old, view.eye_height)),
            lerp_d(f64::from(partial), entity.previous[2], entity.position[2]),
        ];
        view.fov_option = self.settings.fov as i32 as f32;
        let fov = view.calculate_fov(
            partial,
            self.settings.fov as i32,
            self.fov_effect_scale(),
            self.death_time(),
            self.camera_fluid(eye),
            false,
        );
        let [width, height] = self
            .renderer
            .as_ref()
            .map_or([1, 1], |r| [r.config.width, r.config.height]);
        view.setup_perspective(fov, width as f32, height.max(1) as f32);
        view.align_with_entity_distance(
            &entity,
            partial,
            kind,
            |distance| {
                let mut distance = distance * pull;
                self.native_camera_distance(partial, kind.is_mirrored(), &entity, &mut distance);
                distance
            },
            |from, to| {
                let hit = clip_world(
                    &mut rays,
                    Vec3::new(from[0], from[1], from[2]),
                    Vec3::new(to[0], to[1], to[2]),
                    RayBlockMode::Visual,
                    RayFluidMode::None,
                    4096,
                )
                .ok()?;
                (!hit.miss).then_some([hit.hit.location.x, hit.hit.location.y, hit.hit.location.z])
            },
        );
        let mut detached = None;
        self.native_camera_detached(&mut detached);
        if let Some(detached) = detached {
            view.detached = detached;
        }
        self.view = view;
        self.view_first_person = kind.is_first_person();
        Some((
            glam::DVec3::from_array(view.position),
            view.y_rot,
            view.x_rot,
        ))
    }
    /// `Camera.rotation()` as the quads of particles take it: the frame's camera (a
    /// bed's, a front view's, a mod's), not the player's own yaw and pitch.
    pub(super) fn particle_rotation(&self) -> glam::Quat {
        let (yaw, pitch) = self
            .posed_rotation
            .unwrap_or((self.view.y_rot, self.view.x_rot));
        super::rolled_camera(
            super::camera_rotation(CameraType::FirstPerson, yaw, pitch),
            self.posed_roll,
        )
    }
    /// The player as `Camera.alignWithEntity` sees it.
    fn player_camera_entity(&mut self) -> Option<CameraEntity> {
        let (scale, distance) = {
            let p = self.player.as_mut()?;
            (
                p.attribute("minecraft:scale").unwrap_or(1.0) as f32,
                p.attribute("minecraft:camera_distance").unwrap_or(4.0),
            )
        };
        let p = self.player.as_ref()?;
        let sleeping = self.sleeping.map(|head| {
            let state = self.world.block(head[0], head[1], head[2]);
            let props = self
                .pack
                .assets
                .registry
                .state(state)
                .map(|s| &s.properties);
            // BedBlock.getBedOrientation as Direction.toYRot.
            props.and_then(|props| match props.get("facing").map(String::as_str) {
                Some("south") => Some(0.0),
                Some("west") => Some(90.0),
                Some("north") => Some(180.0),
                Some("east") => Some(270.0),
                _ => None,
            })
        });
        // Camera.update: the living mount's scale and camera distance
        // attributes (the happy ghast's is 8, the default 4).
        let mount = self
            .riding
            .and_then(|id| self.mobs.iter().find(|m| m.id == id))
            .map(|m| {
                let attribute = |name: &str, default: f64| {
                    m.kind.attributes.get(name).copied().unwrap_or(default)
                };
                (
                    attribute("minecraft:scale", 1.0) as f32,
                    attribute("minecraft:camera_distance", 4.0),
                )
            });
        // AbstractBoat.positionRider turns a passenger by the boat's
        // deltaRotation after its yRotO was saved, and LocalPlayer.getViewYRot
        // interpolates a passenger's yaw: the boat's turn is spread over the
        // frames of a tick.
        let ride_turn = self
            .riding
            .and_then(|id| self.boats.iter().find(|b| b.id == id))
            .map_or_else(
                || {
                    self.riding
                        .and_then(|id| self.carts.iter().find(|c| c.id == id))
                        .map_or(0.0, |c| c.passenger_yaw_delta)
                },
                |b| b.delta_rotation,
            );
        let entity = CameraEntity {
            position: [p.position.x, p.position.y, p.position.z],
            previous: [
                self.previous_position.x,
                self.previous_position.y,
                self.previous_position.z,
            ],
            // Entity.turn moves the old rotation with the new: the mouse
            // turns the view every frame without interpolation.
            x_rot: self.pitch,
            y_rot: self.yaw,
            x_rot_o: self.pitch,
            y_rot_o: self.yaw - ride_turn,
            eye_height: p.dimensions.eye_height,
            living: Some(LivingCamera {
                scale,
                camera_distance: distance,
                sleeping,
                dead: None,
            }),
            mount,
        };
        Some(entity)
    }
    /// Keep the player's model in step with the player (`LivingEntity.tick`
    /// body turning, `WalkAnimationState`, the swing and the pose).
    pub(super) fn tick_player_model(&mut self) {
        let (scale, nameplate) = self.player.as_mut().map_or_else(
            || (1.0, NameplateDistances::default()),
            |p| {
                let scale = p.attribute("minecraft:scale").unwrap_or(1.0) as f32;
                let nameplate = NameplateDistances {
                    name_tag: p.attribute("minecraft:name_tag_distance").ok(),
                    below_name: p.attribute("minecraft:below_name_distance").ok(),
                };
                (scale, nameplate)
            },
        );
        let Some(p) = self.player.as_ref() else {
            self.player_model = None;
            return;
        };
        if self.player_model.is_none() {
            let Some(kind) = self.res.player_type().clone() else {
                return;
            };
            let mut m = Mob::new(0, kind, p.position, self.yaw);
            // LocalPlayer starts with zero body yaw; the first position packet
            // sets view yaw without seeding yBodyRot from it.
            m.body_yaw = 0.0;
            m.previous_body_yaw = 0.0;
            m.head_pitch = self.pitch;
            self.player_model = Some(m);
        }
        let pose = p.pose;
        // The server's pose for the own player, while the local pose is the one it came over.
        let own_pose = self
            .remote
            .as_ref()
            .and_then(|r| r.own_pose)
            .filter(|&(_, local)| local == pose)
            .map(|(shown, _)| shown);
        let crouching = pose == Pose::Crouching;
        let position = p.position;
        let (fall_flying, fly_ticks, velocity) = (p.fall_flying, p.fall_fly_ticks, p.velocity);
        let spinning = p.auto_spin_attack_ticks > 0;
        let using = self.using.map(|(_, ticks)| ticks as i32 + 1).unwrap_or(0);
        let using_off_hand = self
            .using
            .is_some_and(|(slot, _)| slot == super::shield::OFFHAND_SLOT);
        let use_animation = self
            .using
            .and_then(|(slot, _)| self.stack_in(slot))
            .map_or_else(Default::default, |stack| self.item_use_animation(stack));
        let charged = self.inventory[self.selected]
            .as_ref()
            .is_some_and(|s| s.data().is_some_and(|d| !d.charged.is_empty()));
        let charge_duration = self
            .using
            .and_then(|(slot, _)| self.stack_in(slot))
            .map_or(DEFAULT_CROSSBOW_CHARGE_TICKS, |stack| {
                self.crossbow_charge_preview(stack, &p.random)
            });
        let attack = (self.swing.old_animation, self.swing.animation);
        let swinging = self.swing.swinging();
        // currentSwing.hand().asArm(mainArm).
        let swing_right_arm = swinging.then(|| {
            (self.swing.attack_hand() == mod_api::client::first_person::Hand::Main)
                != self.settings.main_hand_left
        });
        // LivingEntity.isVisuallySwimming and Entity.isInWater.
        let visually_swimming =
            p.pose == Pose::Swimming || (!p.fall_flying && p.pose == Pose::FallFlying);
        let in_water = p.fluids.was_touching_water;
        let in_lava = p.is_in_lava();
        let ticks_frozen = p.ticks_frozen;
        let (yaw, pitch) = (self.yaw, self.pitch);
        let main = self.inventory[self.selected].clone();
        let off = self.offhand.clone();
        let armor = self.armor.clone();
        let riding = self.riding.is_some();
        let hurt = p.health.hurt_animation_time;
        let dead_or_dying = p.health.dead_or_dying();
        let avatar = self.avatar;
        let previous_position = self.previous_position;
        // LivingEntity.getBedOrientation: the model lies in the bed as
        // another player's does (`villager::sleep_pose`).
        let bed = self.sleeping.map_or(0, |head| self.bed_facing(head));
        let spectator = self.spectator();
        let ridden = self.ridden_body();
        if !self.right || self.screen != Screen::Playing || dead_or_dying {
            self.legacy_block_suppressed = None;
        }
        // Combat feel Legacy: mirror first-person 1.8.9 sword blocking in the local player's
        // third-person arm pose without altering gameplay `self.using`.
        let legacy_block = self.legacy_sword_blocking(main.as_ref(), self.offhand.as_ref());
        let (using, using_off_hand, use_animation) = if legacy_block {
            (
                using.max(1),
                false,
                horizon_core::use_animation::UseAnimation::Block,
            )
        } else {
            (using, using_off_hand, use_animation)
        };
        let Some(m) = self.player_model.as_mut() else {
            return;
        };
        // LocalPlayer entered the level at login, not at this model's first pose.
        // Recreating it (or reusing it for a respawn) follows the resident body.
        m.join = self.resident_entities.local_player.join();
        m.extra.ints[1] = bed;
        m.extra.model_scale = scale;
        m.set_nameplate(nameplate);
        // The crouch flag is still last tick's here.
        let (from, at) =
            player_model_positions(previous_position, position, m.extra.crouching, crouching);
        m.previous = from;
        m.position = at;
        let (dx, dz) = (at.x - m.previous.x, at.z - m.previous.z);
        let walked = player_walk_distance(m.previous, at);
        m.previous_yaw = m.yaw;
        m.previous_body_yaw = m.body_yaw;
        m.previous_head_yaw = m.head_yaw;
        m.previous_head_pitch = m.head_pitch;
        // A mod's shown pitch lasts the tick it was set in, and is eased from in the next, as
        // the head yaw it sets is.
        m.extra.shown_head_pitch = [None, m.extra.shown_head_pitch[0]];
        m.yaw = yaw;
        m.head_yaw = yaw;
        m.head_pitch = pitch;
        match ridden {
            Some(RiddenBody::Living(id, prev_body, body, _)) => {
                m.extra.mount = Some(id);
                m.extra.vehicle_body = Some((id, prev_body, body));
            }
            _ => {
                m.extra.mount = None;
                m.extra.vehicle_body = None;
            }
        }
        match ridden {
            // AbstractBoat.positionRider (clampRotation): assigns the boat's
            // raw yaw to the passenger's body yaw each tick.
            Some(RiddenBody::Boat(boat)) => m.body_yaw = boat,
            Some(RiddenBody::Living(_, _, body, true)) => m.body_yaw = body,
            // Other living mounts affect only `LivingEntityRenderer.solveBodyRot`.
            Some(RiddenBody::Living(..)) | None => {
                let mut target = m.body_yaw;
                if dx * dx + dz * dz > 0.002_500_000_2 {
                    // LivingEntity.tick: walking backwards the body faces away from
                    // the walk direction, not along it.
                    let walk = (dz.atan2(dx) as f32).to_degrees() - 90.0;
                    let facing = (wrap(yaw) - walk).abs();
                    target = if 95.0 < facing && facing < 265.0 {
                        walk - 180.0
                    } else {
                        walk
                    };
                }
                if swinging {
                    target = yaw;
                }
                // tickHeadTurn: ease toward the target, within 50 degrees of the head.
                m.body_yaw += wrap(target - m.body_yaw) * 0.3;
                let diff = wrap(yaw - m.body_yaw);
                if diff.abs() > 50.0 {
                    m.body_yaw += diff - diff.signum() * 50.0;
                }
            }
        }
        if riding {
            // LivingEntity.calculateEntityAnimation: a passenger stops the
            // walk animation (WalkAnimationState.stop), so the seat moving with
            // the vehicle does not swing the legs.
            m.previous_limb_speed = 0.0;
            m.limb_speed = 0.0;
            m.limb_position = 0.0;
        } else {
            // WalkAnimationState.update(min(distance * 4, 1), 0.4).
            m.previous_limb_speed = m.limb_speed;
            m.limb_speed += ((walked * 4.0).min(1.0) - m.limb_speed) * 0.4;
            m.limb_position += m.limb_speed;
        }
        // Its idle swing holds with the world under `HORIZON_STILL`.
        if self.clock.runs_normally() || !self.clock.still() {
            m.age = m.age.wrapping_add(1);
        }
        m.anim.attack_anim_o = attack.0;
        m.anim.attack_anim = attack.1;
        m.extra.set_main_hand_stack(main);
        m.extra
            .set_slot_stack(horizon_items::equipment::OFFHAND, off);
        // The worn stacks, for the elytra's glint (`WingsLayer`).
        for (slot, stack) in horizon_items::equipment::ARMOR.into_iter().zip(armor) {
            m.extra.set_slot_stack(slot, stack);
        }
        m.extra.crouching = crouching;
        // Guests and server players take their pose from DATA_POSE, not here.
        // `Player.getDesiredPose`: sleeping comes before what the body does.
        m.extra.avatar_pose = if bed != 0 {
            Pose::Sleeping
        } else {
            own_pose.unwrap_or(pose)
        };
        // What custom entity model animations read of the fluids (`is_in_water`, crawling).
        m.fluids.in_water = in_water;
        m.fluids.in_lava = in_lava;
        // Entity.DATA_TICKS_FROZEN: `isFullyFrozen` is the shiver of
        // `LivingEntityRenderer.isShaking` (#11217).
        m.ticks_frozen = ticks_frozen;
        m.extra.passenger = riding;
        m.extra.previous_velocity = m.velocity;
        m.velocity = velocity;
        m.extra.fall_flying = fall_flying;
        m.extra.fall_fly_ticks = fly_ticks;
        m.extra.auto_spin_attack = spinning;
        // LivingEntity.DATA_ARROW_COUNT_ID and DATA_STINGER_COUNT_ID: as the
        // server synced them, else the local body's own.
        (m.extra.stuck.arrows, m.extra.stuck.stingers) = match &self.remote {
            Some(r) => (r.own_arrows, r.own_stingers),
            None => (self.combat.stuck.arrows, self.combat.stuck.stingers),
        };
        m.extra.shoulder_parrots = match &self.remote {
            Some(r) => r.own_shoulders,
            None => shoulder_variants(self.level.player_extra.as_ref()),
        };
        m.extra.main_hand_left = self.settings.main_hand_left;
        m.extra.hidden_model_parts = !self.settings.file.model_customisation() & 0x7F;
        m.extra.spectator = spectator;
        m.extra.using_item = using;
        m.extra.using_off_hand = using_off_hand;
        m.extra.use_animation = use_animation;
        m.extra.charged = charged;
        m.extra.ints[5] = charge_duration;
        m.extra.elytra.tick(fall_flying, crouching, velocity);
        m.extra.swim.tick(visually_swimming, in_water);
        // The local player's ClientAvatarState, its cloak in the model's frame
        // (the model stands 0.125 lower while crouching).
        m.extra.avatar = avatar;
        if crouching {
            m.extra.avatar.cloak[1] -= 0.125;
            m.extra.avatar.cloak_o[1] -= 0.125;
        }
        m.extra.swing_right_arm = swing_right_arm;
        m.anim.swing_animation = self.swing.current.map(|c| c.animation).unwrap_or_default();
        m.extra.swing_stab = m.anim.swing_animation.kind == 2;
        m.hurt_time = hurt;
    }
    /// Face `yaw`, as a control command asks: the local player's `yRot` is never wrapped
    /// (`Entity.turn` only adds to it), so turn the shortest way from where it is.
    pub(in crate::game) fn face_yaw(&mut self, yaw: f32) {
        // A direction to a non-number would stay in the sum for good.
        if yaw.is_finite() {
            self.yaw += crate::camera::wrap_degrees(yaw - self.yaw);
        }
    }
    /// `Entity.turn` for the player, by the mouse, a pad, the arrow keys or an
    /// agent's `turn`.
    /// The model's old pitch is the player's `xRotO`, which the turn moves
    /// with `xRot` (`turn_rotation`).
    pub(in crate::game) fn turn_player(&mut self, xo: f64, yo: f64) {
        // `player_turn`: a mod hears the turn before the view moves and may
        // change the deltas or cancel it; without a listener this costs nothing.
        let mut xo = xo;
        let mut yo = yo;
        let mut cancel = false;
        if mod_api::__private::listened(mod_api::HookId::PlayerTurn) {
            self.native_player_turn(&mut xo, &mut yo, &mut cancel);
        }
        if cancel {
            return;
        }
        let pitch_o = self.player_model.as_ref().map(|m| m.previous_head_pitch);
        let rotation = turn_rotation(self.yaw, self.pitch, pitch_o, xo, yo);
        // The held lead's old look (`LocalPlayer.getRopeHoldPosition`'s
        // `yRotO`/`xRotO`) turns with the view (#10276).
        self.rope_rot_old = rope_old_after_turn(self.rope_rot_old, self.yaw, self.pitch, xo, yo);
        self.yaw = rotation.y_rot;
        self.pitch = rotation.x_rot;
        if let Some(m) = self.player_model.as_mut() {
            m.previous_head_pitch = rotation.x_rot_o;
            m.head_pitch = rotation.x_rot;
        }
        // Entity.turn ends in AbstractBoat.onPassengerTurned: clampRotation
        // keeps the view within 105 degrees of the boat at every turn, not
        // only at the tick, so it never swings past and back.
        if let Some(b) = self
            .riding
            .and_then(|id| self.boats.iter().find(|b| b.id == id))
        {
            // clampRotation moves `yRotO` with the view.
            self.rope_rot_old.0 += super::boats::clamp_rider_yaw(&mut self.yaw, b.yaw);
        }
    }
    /// What the player rides that sets their body's yaw: a boat's yaw, or a
    /// living vehicle's body yaw. Minecarts and cushions leave it to the
    /// player's own turn.
    fn ridden_body(&self) -> Option<RiddenBody> {
        let id = self.riding?;
        if let Some(b) = self.boats.iter().find(|b| b.id == id) {
            return Some(RiddenBody::Boat(b.yaw));
        }
        let m = self.mobs.iter().find(|m| m.id == id)?;
        Some(RiddenBody::Living(
            m.id,
            m.previous_body_yaw,
            m.body_yaw,
            horizon_client::mobs::riders::positions_living_body(m),
        ))
    }
    /// `Entity.setOldRot` after a server sets the player's rotation
    /// (`handleRotatePlayer`): the model's yaw snaps to it instead of easing
    /// in over the next tick (`absSnapRotationTo` snaps both old rotations).
    /// The head yaw is not touched: vanilla never writes `yHeadRot`/
    /// `yHeadRotO` there (`Player.aiStep` sets `yHeadRot` on the next tick),
    /// so the head eases into the new yaw over that tick, as
    /// `tick_player_model`'s copy does here. The body's own yaw is not the
    /// player's `yRot` and still eases in `tick_player_model`.
    pub(super) fn snap_player_model_rotation(&mut self) {
        let (yaw, pitch) = (self.yaw, self.pitch);
        if let Some(m) = self.player_model.as_mut() {
            m.previous_yaw = yaw;
            m.yaw = yaw;
            m.previous_head_pitch = pitch;
            m.head_pitch = pitch;
        }
    }
    /// `LevelExtractor`'s skip of the camera entity: the body shows for
    /// detached views and sleepers.
    pub(super) fn own_body_in_view(&self) -> bool {
        body_visible_in_view(self.view.detached, self.sleeping.is_some())
    }
    /// Whether the player's own model shows in the world view (its body or,
    /// while invisible, only its armour and held items).
    pub(super) fn player_model_shown(&self) -> bool {
        (self.own_body_in_view()
            || shadow_pass_takes_own_model(
                self.occlusion.shadow_casters.1,
                self.pack_ids.is_some(),
                self.spectator(),
            ))
            && self
                .player
                .as_ref()
                .is_some_and(|p| !p.health.dead_or_dying())
    }
    /// `Entity.isInvisible` for the player itself (`own_invisible`).
    pub(super) fn own_invisible(&self) -> bool {
        own_invisible(
            &self.potions.effects,
            self.remote.as_ref().is_some_and(|r| r.own_invisible),
        )
    }
    /// `Entity.isCurrentlyGlowing` for the player itself (`own_glowing`).
    fn own_glowing(&self) -> bool {
        own_glowing(
            &self.potions.effects,
            self.remote.as_ref().is_some_and(|r| r.own_glowing),
        )
    }
    /// Whether the player's own body is drawn (`body_visible`).
    pub(super) fn own_body_visible(&self) -> bool {
        body_visible(self.own_invisible(), self.player_team())
    }
    /// The local player's model for the world entity pass (or the shadow-only pass).
    pub(super) fn player_model_geometry(
        &self,
        camera: glam::DVec3,
        alpha: f64,
        first_person: Option<&mod_api::FirstPersonBody>,
        out: &mut Vec<horizon_client_render::render_geometry::Vertex>,
    ) {
        use mod_api::FirstPersonBodyLayer as Layer;

        if first_person.is_none() && !self.player_model_shown() {
            return;
        }
        let Some(m) = self.player_model.as_ref() else {
            return;
        };
        let offset =
            first_person.map_or(glam::Vec3::ZERO, |body| glam::Vec3::from_array(body.offset));
        let world_camera = camera;
        // These helpers work in camera-relative world space. Moving their origin together
        // translates all model, equipment and hook meshes without changing the simulation.
        let camera = world_camera - offset.as_dvec3();
        let shows = |layer| first_person.is_none_or(|body| !body.layer_hidden(layer));
        let eye = self
            .player
            .as_ref()
            .map_or_else(|| m.eye_height(), |p| f64::from(p.dimensions.eye_height));
        let probe = entity_light_block(m.position, m.extra.crouching, eye);
        let light = self.world.light(probe[0], probe[1], probe[2]);
        let packed = (u32::from(light >> 4) * 16) | ((u32::from(light & 15) * 16) << 8);
        let atlas = &self.gui.atlas;
        let lookup = |name: &str| atlas.sprites.get(name).map(|r| [r.u0, r.v0, r.u1, r.v1]);
        let start = out.len();
        let body = self.own_body_visible();
        // The mods' pre hooks (`render_player_pre`, then `render_living_pre`), as for the other
        // players: a cancel skips the rest of this player's drawing and its post hooks, and the
        // name tag pass leaves it out too. Its flames and shadow stay.
        let name = self.own_profile_name();
        let who = PlayerRender {
            name: &name,
            local: true,
        };
        let hooks = self.mob_render_listened();
        let pre = self.mod_render_pre(
            m,
            Some(who),
            hooks,
            alpha as f32,
            camera,
            packed,
            first_person.map_or_else(Default::default, |body| body.hidden),
            out,
        );
        let Some(hidden) = pre else {
            return;
        };
        // What it wears and holds as a mod's `render_worn_equipment` lets it be drawn: its
        // armour, wings, held and head items read it; the screens' previews don't.
        let _equipment = self.mod_render_equipment(m, true, alpha as f32);
        let _appearance = self.mod_render_appearance(m, true, alpha as f32);
        // The colour of its own model as a mod's `render_living_tint` gave it.
        let _tint = self.mod_render_tint(m, true, alpha as f32);
        let _model_posed = self.mod_model_posed_scope(true);
        // The mods' layers' posed parts, kept from the draw below while they want them.
        let mut parts = None;
        let layer_plan = self.entity_layer_plan(m);
        let _stock_layers = (!layer_plan.hidden.is_empty()).then(|| {
            horizon_client::mobs::stock_layer_mask::StockLayerScope::enter(layer_plan.hidden)
        });
        let layers = if shows(Layer::CustomLayers) {
            layer_plan.layers
        } else {
            None
        };
        let want_parts = hooks.any_post_for(true) || layers.is_some();
        let armor = if shows(Layer::Helmet) {
            self.player_armor_layers()
        } else {
            self.player_armor_layers_without_helmet()
        };
        // The same pieces as the renderer's armour coverage reads them (#30811): the own
        // player's draws pass the armour as `armor` layers with an empty `WornArmor`, so
        // without this the 3D skin layers' covered parts would stay drawn for the own
        // player. The helmet omission above applies to the coverage too: no helmet
        // drawn, no hat covered. The coverage reads the pieces only on the extruded
        // body (`render_visible_with_packs` checks `skin_3d`), so with 3D skin layers
        // off — no extruded model — the pieces are not resolved a second time here.
        let mut worn = if m.skin_3d.is_some() {
            self.mob_armor_layers(m)
        } else {
            Default::default()
        };
        if !shows(Layer::Helmet) {
            worn.armor[0] = None;
        }
        // A spectator still draws its own model in third person: the poses'
        // visibility (set by player_model_visibility) hides body parts, and
        // translucent_body marks the body OIT for the ghostly look. Only first
        // person without opt-in and dead players skip the world draw.
        let dynamic = m
            .skin
            .as_deref()
            .and_then(|s| self.dynamic_textures.player_skin(s));
        let dynamic_skin = dynamic.map(|(handle, _)| handle);
        if body || self.spectator() {
            horizon_client::mobs::render::with_dynamic_skin(dynamic_skin, || {
                // A normal world draw only. The pack's shadow-only pass,
                // first-person body and armour draws read the CPU vertices.
                if matches!(dynamic, Some((_, true)))
                    && first_person.is_none()
                    && self.own_body_in_view()
                    && !self.own_invisible()
                    && !self.own_glowing()
                    && !self.spectator()
                    && !want_parts
                    && !hooks.any_pre()
                    && self.pack_ids.is_none()
                    && !mod_api::__private::listened(mod_api::HookId::EntityOutline)
                    && self.native_shaders.picked.is_empty()
                    && self.renderer.as_ref().is_some_and(|r| r.skins_cutouts())
                {
                    let mut store = self.skin_models.borrow_mut();
                    let mut frame = self.skin_frame.borrow_mut();
                    let mut skin = horizon_client::mobs::skin::Skin::new(&mut store, &mut frame);
                    horizon_client::mobs::render::render_skinned(
                        m,
                        alpha as f32,
                        camera,
                        &lookup,
                        packed,
                        self.res.mob_data(),
                        &worn,
                        &armor,
                        hidden,
                        want_parts.then_some(&mut parts),
                        out,
                        &mut skin,
                    );
                    return;
                }
                horizon_client::mobs::render::render_with_hidden(
                    m,
                    alpha as f32,
                    camera,
                    &lookup,
                    packed,
                    self.res.mob_data(),
                    &worn,
                    &armor,
                    hidden,
                    want_parts.then_some(&mut parts),
                    out,
                );
            });
        } else {
            horizon_client::mobs::render::render_layers(
                m,
                alpha as f32,
                camera,
                &lookup,
                packed,
                self.res.mob_data(),
                &Default::default(),
                &armor,
                want_parts.then_some(&mut parts),
                out,
            );
        }
        // AvatarRenderer.shouldRenderLayers: a spectator draws no layers.
        if horizon_client::mobs::render::layers_shown(m) {
            let chest = self.armor[1].as_ref().map(|s| &*s.item);
            // CapeLayer: no cape on an invisible player (`isInvisible`, whoever looks), nor
            // when a mod's `render_player_pre` hid it.
            if !self.own_invisible() && !horizon_client::mobs::render::hides_cape(m, &hidden) {
                self.player_cape_geometry(m, chest, camera, alpha as f32, packed, out);
            }
            if shows(Layer::Ears) {
                self.player_ears_geometry(m, &name, camera, alpha as f32, packed, out);
            }
            if shows(Layer::Cosmetics) {
                self.own_layers_geometry(
                    m,
                    horizon_hooks::players::Pass::World,
                    world_camera,
                    offset,
                    alpha as f32,
                    packed,
                    out,
                );
            }
            if shows(Layer::Elytra) {
                self.player_elytra_geometry(m, chest, camera, alpha as f32, packed, out);
            }
            self.spin_attack_geometry(m, camera, alpha as f32, packed, out);
            self.shoulder_parrots_geometry(m, camera, alpha as f32, packed, out);
            if shows(Layer::StuckItems) {
                self.stuck_in_body_geometry(
                    m,
                    self.own_entity_id(),
                    camera,
                    alpha as f32,
                    packed,
                    out,
                );
            }
            if shows(Layer::HeldItems) {
                self.held_item_geometry(m, camera, alpha, packed, true, None, out);
            }
            // CustomHeadLayer: a pumpkin, skull or other head item.
            if shows(Layer::HeadItem) {
                self.head_item_geometry(m, camera, alpha, packed, true, out);
            }
            // Mods' layers (`register_entity_layers`), over vanilla's.
            let stock_context = crate::game::native_entity_layers::StockLayerContext {
                hidden: layer_plan.hidden,
                modded_renderer: false,
                in_world: true,
                invisible: self.own_invisible(),
                hidden_parts: hidden,
                first_person,
                player_name: Some(&name),
                local_player: true,
                in_gui: false,
            };
            self.mod_layer_geometry(
                m,
                Some(who),
                parts,
                layers,
                stock_context,
                alpha as f32,
                camera,
                packed,
                out,
            );
        }
        // The post hooks, whether or not the layers drew (a spectator draws none).
        self.mod_render_post(m, Some(who), parts, alpha as f32, camera, packed, out);
        // Minecraft.shouldEntityAppearGlowing: shared flag 6 (`own_glowing`), or a
        // spectator holding Highlight Players.
        let vanilla = (self.own_glowing() || self.spectator_highlights("minecraft:player"))
            .then(|| super::glowing::team_color(self.player_team()));
        let id = u32::try_from(self.own_entity_id()).unwrap_or(0);
        if let Some(color) = self.entity_outline(id, "minecraft:player", vanilla) {
            // LivingEntityRenderer.getRenderType: an invisible glowing body
            // still draws its outline.
            if !body {
                let mut silhouette = Vec::new();
                horizon_client::mobs::render::render_with_hidden(
                    m,
                    alpha as f32,
                    camera,
                    &lookup,
                    packed,
                    self.res.mob_data(),
                    &worn,
                    &[],
                    first_person.map_or_else(Default::default, |_| hidden),
                    None,
                    &mut silhouette,
                );
                self.mark_outline(&silhouette, color);
            }
            self.mark_outline(&out[start..], color);
        }
    }
    /// `extractEntityInInventoryFollowsMouse`: the player in the box
    /// `[x0, x1) x [y0, y1)`, `size` pixels per block, turned toward the
    /// cursor; drawn with a depth buffer and back-face culling.
    pub(super) fn draw_player_preview(
        &self,
        batch: &mut HudBatch,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        size: f32,
        offset_y: f32,
    ) {
        let cursor = self.cursor.pixel();
        let Some(m) = self.player_model.as_ref() else {
            return;
        };
        if self
            .player
            .as_ref()
            .is_some_and(|p| p.health.dead_or_dying())
        {
            return;
        }
        let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
        let x_angle = ((cx - cursor.0) / 40.0).atan();
        let y_angle = ((cy - cursor.1) / 40.0).atan();
        let mut m = m.clone();
        // `extractEntityInInventory` divides the size by the entity's scale: the
        // preview is the same size whatever the player's scale.
        m.extra.model_scale = 0.0;
        m.extra.mount = None;
        m.extra.vehicle_body = None;
        // The render state: still, facing out, the head toward the cursor.
        m.previous = m.position;
        m.body_yaw = 180.0 + x_angle * 20.0;
        m.previous_body_yaw = m.body_yaw;
        m.head_yaw = m.body_yaw + x_angle * 20.0;
        m.previous_head_yaw = m.head_yaw;
        m.head_pitch = -y_angle * 20.0;
        m.previous_head_pitch = m.head_pitch;
        m.extra.shown_head_pitch = [None; 2];
        m.position.y += 0.125 * f64::from(u8::from(m.extra.crouching));
        m.previous = m.position;
        let camera = glam::DVec3::new(m.position.x, m.position.y, m.position.z);
        let atlas = &self.gui.atlas;
        let lookup = |name: &str| atlas.sprites.get(name).map(|r| [r.u0, r.v0, r.u1, r.v1]);
        let mut verts = Vec::new();
        let layer_plan = self.entity_layer_plan(&m);
        let _stock_layers = (!layer_plan.hidden.is_empty()).then(|| {
            horizon_client::mobs::stock_layer_mask::StockLayerScope::enter(layer_plan.hidden)
        });
        let mut parts = None;
        let want_parts = layer_plan.layers.is_some();
        // A spectator preview still draws its own model: the poses'
        // visibility hides body parts, leaving the head and its layers.
        let body = self.own_body_visible() || self.spectator();
        let (data, armour) = (self.res.mob_data(), self.player_armor_layers());
        // The same pieces as the armour coverage reads them (#30811), as in the world
        // draw: resolved only for the extruded body, not when 3D skin layers are off.
        let worn = if m.skin_3d.is_some() {
            self.mob_armor_layers(&m)
        } else {
            Default::default()
        };
        let _model_posed = self.mod_model_posed_scope(true);
        let dynamic_skin = m
            .skin
            .as_deref()
            .and_then(|s| self.dynamic_textures.lookup(s).map(|(h, _)| h));
        // A screen preview: custom entity model animations see is_in_gui = 1.
        horizon_client::mobs::cem_anim::in_gui(|| {
            let light = 240 | 240 << 8;
            if body {
                horizon_client::mobs::render::with_dynamic_skin(dynamic_skin, || {
                    horizon_client::mobs::render::render_with_hidden(
                        &m,
                        1.0,
                        camera,
                        &lookup,
                        light,
                        data,
                        &worn,
                        &armour,
                        Default::default(),
                        want_parts.then_some(&mut parts),
                        &mut verts,
                    );
                });
            } else {
                horizon_client::mobs::render::render_layers(
                    &m,
                    1.0,
                    camera,
                    &lookup,
                    light,
                    data,
                    &Default::default(),
                    &armour,
                    want_parts.then_some(&mut parts),
                    &mut verts,
                );
            }
        });
        let chest = self.armor[1].as_ref().map(|s| &*s.item);
        let name = self.own_profile_name();
        if !self.own_invisible() {
            horizon_client::mobs::cem_anim::in_gui(|| {
                self.player_cape_geometry(&m, chest, camera, 1.0, 240 | 240 << 8, &mut verts);
            });
        }
        self.player_ears_geometry(&m, &name, camera, 1.0, 240 | 240 << 8, &mut verts);
        let picture = horizon_hooks::players::Pass::Picture;
        self.own_layers_geometry(
            &m,
            picture,
            camera,
            glam::Vec3::ZERO,
            1.0,
            240 | 240 << 8,
            &mut verts,
        );
        // `WingsLayer` draws through `RenderTypes.armorCutoutNoCull`: the
        // wings' faces show from both sides (the elytra texture is empty on
        // the face that looks at the body).
        let wings_start = verts.len();
        horizon_client::mobs::cem_anim::in_gui(|| {
            self.player_elytra_geometry(&m, chest, camera, 1.0, 240 | 240 << 8, &mut verts);
        });
        let wings = wings_start..verts.len();
        let mut redrawn = Vec::new();
        self.shoulder_parrots_geometry(&m, camera, 1.0, 240 | 240 << 8, &mut verts);
        self.held_item_geometry(&m, camera, 1.0, 240 | 240 << 8, false, None, &mut verts);
        self.head_item_geometry(&m, camera, 1.0, 240 | 240 << 8, false, &mut verts);
        if layer_plan.layers.is_some() {
            let who = PlayerRender {
                name: &name,
                local: true,
            };
            let stock_context = crate::game::native_entity_layers::StockLayerContext {
                hidden: layer_plan.hidden,
                modded_renderer: false,
                in_world: false,
                invisible: self.own_invisible(),
                hidden_parts: Default::default(),
                first_person: None,
                player_name: Some(&name),
                local_player: true,
                in_gui: true,
            };
            redrawn = self.mod_layer_geometry(
                &m,
                Some(who),
                parts,
                layer_plan.layers,
                stock_context,
                1.0,
                camera,
                240 | 240 << 8,
                &mut verts,
            );
        }
        let wings = if redrawn.is_empty() {
            std::slice::from_ref(&wings)
        } else {
            &redrawn[..]
        };
        let height = if m.extra.crouching { 1.5 } else { 1.8 };
        // PictureInPictureRenderer: the box centre, (size, size, -size);
        // then the translation and Rz(pi) * Rx(y_angle * 20 degrees).
        let gui = glam::Mat4::from_translation(glam::Vec3::new(cx, cy, 0.0))
            * glam::Mat4::from_scale(glam::Vec3::new(size, size, -size))
            * glam::Mat4::from_translation(glam::Vec3::new(0.0, height / 2.0 + offset_y, 0.0))
            * glam::Mat4::from_rotation_z(std::f32::consts::PI)
            * glam::Mat4::from_rotation_x((y_angle * 20.0).to_radians());
        let fire = self
            .player
            .as_ref()
            .filter(|p| p.fire_ticks > 0 && !p.spectator && !self.own_flames_hidden())
            .map(|p| (p.dimensions.width, p.dimensions.height));
        let glints = preview_glint_quads(&verts, gui, wings, self.glint_frame);
        let quads = player_preview_quads_no_cull(verts, gui, fire, &atlas.sprites, wings);
        emit_preview(batch, quads, glints, [x0, y0, x1, y1]);
    }
    /// The survival inventory's player box (`InventoryScreen`).
    pub(super) fn draw_inventory_player(&self, batch: &mut HudBatch, ox: f32, oy: f32) {
        if self.screen == Screen::Inventory {
            self.draw_player_preview(
                batch,
                ox + 26.0,
                oy + 8.0,
                ox + 75.0,
                oy + 78.0,
                30.0,
                0.0625,
            );
        }
    }
}

/// What a `WingsLayer` reads of its wearer's render state: a player's cape
/// texture, `isBaby`, the `elytraRot` angles and `isCrouching`.
#[derive(Clone, Copy)]
struct Wearer<'a> {
    cape: Option<&'a str>,
    baby: bool,
    angles: [f32; 3],
    crouching: bool,
}

impl Game<'_> {
    /// `WingsLayer` for a player wearing `chest`.
    pub(in crate::game) fn player_elytra_geometry(
        &self,
        m: &Mob,
        chest: Option<&str>,
        camera: glam::DVec3,
        partial: f32,
        light: u32,
        out: &mut Vec<horizon_client_render::render_geometry::Vertex>,
    ) {
        if horizon_client::mobs::stock_layer_mask::hidden_stock_layers()
            .contains(mod_api::StockLayer::Wings)
        {
            return;
        }
        let stack = m
            .extra
            .slot_stack(horizon_items::equipment::CHEST)
            .filter(|s| chest == Some(&*s.item));
        let mut base = horizon_client::mobs::render::base_transform(m, partial, camera);
        // The wings hang from the shoulders: a body a mod bent carries them on its chest.
        if let Some(upper) = horizon_client::mobs::render::upper_body(m, self.res.mob_data()) {
            base *= upper;
        }
        let wearer = Wearer {
            cape: m.cape.as_deref(),
            baby: false,
            angles: m.extra.elytra.angles(partial),
            crouching: m.extra.crouching,
        };
        self.worn_wings_geometry(m, partial, chest, stack, wearer, base, light, out);
    }
    /// `HumanoidMobRenderer` adds a `WingsLayer`: a zombie, husk, drowned, frostbite,
    /// zombie villager, skeleton, stray, wither skeleton, bogged, parched,
    /// piglin, piglin brute or zombified piglin draws the elytra its chest slot
    /// holds, on the baby elytra model while it is a baby. A mob never glides or
    /// crouches, so its `elytraAnimationState` rests at the standing angles. A mannequin
    /// has the player's renderer, so its wings follow its pose as a player's do.
    pub(in crate::game) fn humanoid_mob_wings_geometry(
        &self,
        m: &Mob,
        camera: glam::DVec3,
        partial: f32,
        light: u32,
        out: &mut Vec<horizon_client_render::render_geometry::Vertex>,
    ) {
        if !has_wings_layer(m.species())
            || horizon_client::mobs::stock_layer_mask::hidden_stock_layers()
                .contains(mod_api::StockLayer::Wings)
        {
            return;
        }
        if horizon_client::mobs::render::avatar(m) {
            let chest = m.extra.slot_id(horizon_items::equipment::CHEST);
            return self.player_elytra_geometry(m, chest, camera, partial, light, out);
        }
        use horizon_client::mobs::finalize;
        // `getEquipmentIfRenderable`'s copy of the chest stack, its
        // enchantments included for the glint.
        let Some(stack) = finalize::item_stack(m, finalize::CHEST) else {
            return;
        };
        let base = horizon_client::mobs::render::base_transform(m, partial, camera);
        let wearer = Wearer {
            cape: None,
            baby: m.is_baby(),
            angles: horizon_client::mobs::ElytraAnimation::RESTING,
            crouching: false,
        };
        self.worn_wings_geometry(
            m,
            partial,
            Some(&*stack.item),
            Some(&stack),
            wearer,
            base,
            light,
            out,
        );
    }
    /// `WingsLayer` for any wearer, as a mod's `render_worn_equipment` lets it draw:
    /// hidden, without its glint, or tinted.
    fn worn_wings_geometry(
        &self,
        mob: &Mob,
        partial: f32,
        chest: Option<&str>,
        stack: Option<&horizon_client::items::ItemStack>,
        wearer: Wearer<'_>,
        base: glam::Mat4,
        light: u32,
        out: &mut Vec<horizon_client_render::render_geometry::Vertex>,
    ) {
        // As a mod's `render_worn_equipment` lets the wings be drawn.
        let shown = horizon_client::mobs::render::shown_equipment();
        let (wings, glint) = (
            mod_api::EquipmentRenderSlot::Elytra,
            mod_api::EquipmentRenderPart::Glint,
        );
        if shown.hides(wings, mod_api::EquipmentRenderPart::Base) {
            return;
        }
        let overlay = if shown.hides(wings, glint) {
            0
        } else {
            self.wings_overlay(stack)
        };
        let start = out.len();
        self.wings_geometry(
            Some(mob),
            partial,
            chest,
            stack,
            wearer.cape,
            wearer.baby,
            base,
            wearer.angles,
            wearer.crouching,
            light,
            overlay,
            out,
        );
        horizon_client::mobs::render::tint_vertices(&mut out[start..], shown.tint_color(wings));
    }
    /// `WingsLayer` draws through `EquipmentLayerRenderer.renderLayers`: the
    /// armour glint when the worn elytra `hasFoil()`.
    pub(super) fn wings_overlay(&self, stack: Option<&horizon_client::items::ItemStack>) -> u32 {
        let item_glint = |item: &str| {
            let props = &self.res.items().enchantments.props;
            props.get(item).and_then(|p| p.glint)
        };
        match stack {
            Some(s) if s.has_foil(item_glint(&s.item)) => horizon_client::mobs::render::ARMOR_GLINT,
            _ => 0,
        }
    }
    /// `WingsLayer.submit` for any wearer: the wings of `chest`'s equipment
    /// asset on `base` (the wearer's model transform), `baby` for the baby
    /// elytra model. `cape` is a player's own cape texture, which has its
    /// elytra (`WingsLayer.getPlayerElytraTexture`). `stack` is the worn
    /// stack when known: an OptiFine CIT elytra rule for it replaces the
    /// texture, the cape's too, as OptiFine's `LayerElytra` does.
    pub(super) fn wings_geometry(
        &self,
        mob: Option<&Mob>,
        partial: f32,
        chest: Option<&str>,
        stack: Option<&horizon_client::items::ItemStack>,
        cape: Option<&str>,
        baby: bool,
        base: glam::Mat4,
        angles: [f32; 3],
        crouching: bool,
        light: u32,
        overlay: u32,
        out: &mut Vec<horizon_client_render::render_geometry::Vertex>,
    ) {
        // The worn stack's own `equippable`, for the chest slot, with an asset
        // (getEquipmentIfRenderable: anything else counts as nothing worn).
        // A mod's appearance for the chest slot draws the wings as it draws the chest.
        let drawn = stack.map(|s| horizon_client::mobs::render::drawn_armor(1, s));
        let stack = drawn.as_deref();
        let equippable = match stack {
            Some(s) => horizon_client::item_sync::equippable(s, self.items()),
            None => chest
                .and_then(|item| horizon_client::item_sync::item_equippable(item, self.items())),
        };
        let Some(asset) = equippable
            .filter(|e| e.slot == "chest")
            .and_then(|e| e.asset_id)
        else {
            return;
        };
        let assets = &self.armor_stand_assets;
        let Some((texture, _)) = assets
            .equipment
            .get(&asset)
            .and_then(|k| k.get("wings"))
            .and_then(|layers| layers.first())
        else {
            return;
        };
        let sprites = &self.gui.atlas.sprites;
        let layer_key = if baby {
            "elytra_baby#main"
        } else {
            "elytra#main"
        };
        let cem = self
            .res
            .mob_data()
            .cem
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Without a wearer (an armor stand) there is no animation context: keep vanilla wings.
        let custom = match mob {
            Some(m) if !cem.is_empty() => cem.layer_of(layer_key, m),
            _ => None,
        };
        let Some(model) = custom.map(|c| c.model.as_ref()).or_else(|| {
            assets
                .player
                .get(if baby { "elytra_baby" } else { "elytra" })
                .map(|part| &**part)
        }) else {
            return;
        };
        let rule = stack.and_then(|s| self.cit_worn_rule(horizon_client::cit::Kind::Elytra, s));
        let rule_rect = horizon_client::cit_armor::wings(rule, cape, |s| sprites.get(s));
        let drawn_texture = custom
            .and_then(|c| c.texture_for(texture))
            .filter(|t| sprites.get(*t).is_some())
            .unwrap_or(texture);
        let Some(rect) = rule_rect
            .or_else(|| sprites.get(drawn_texture))
            .or_else(|| sprites.get(texture))
        else {
            return;
        };
        let base = base * glam::Mat4::from_translation(glam::Vec3::new(0.0, 0.0, 0.125));
        let pose = |part: &horizon_client::mobs::Part| {
            let mut p = part.pose;
            if part.name == "left_wing" || part.name == "right_wing" {
                let invert = if part.name == "left_wing" { 1.0 } else { -1.0 };
                p[1] = if crouching {
                    3.0 + horizon_client::mobs::anim::legacy_crouch_attachment_y()
                } else {
                    0.0
                };
                p[3] = angles[0];
                p[4] = invert * angles[1];
                p[5] = invert * angles[2];
            }
            p
        };
        // The elytra is an equipment model posed by this path alone: a CEM layer
        // runs its own animation after the vanilla wing pose, and when a mod
        // listens, `living_model_posed` can edit the result. Draw both the base
        // and emissive passes from the complete poses so CEM visibility holds.
        let mut poses = horizon_client::mobs::anim::Poses::new(model);
        fn apply(
            part: &horizon_client::mobs::Part,
            poses: &mut horizon_client::mobs::anim::Poses,
            pose: &dyn Fn(&horizon_client::mobs::Part) -> [f32; 9],
        ) {
            poses.get(&part.name).copy_from_slice(&pose(part));
            for child in &part.children {
                apply(child, poses, pose);
            }
        }
        apply(model, &mut poses, &pose);
        if let (Some(m), Some(c)) = (mob, custom) {
            let s = horizon_client::mobs::anim::state(m, partial);
            if let Some(animation) = c.animation.as_ref() {
                animation.run(m, &s, &mut poses);
            }
        }
        if let Some(mob) = mob {
            horizon_client::mobs::render::fire_living_model_posed(
                mob, partial, layer_key, model, &mut poses,
            );
        }
        horizon_client::mobs::render::draw(
            model,
            base,
            &poses,
            [rect.u0, rect.v0, rect.u1, rect.v1],
            0xFFFF_FFFF,
            light,
            overlay,
            out,
        );
        // The elytra texture's OptiFine emissive overlay (not a cape's), full bright.
        let emissive_texture: &str = if rule_rect.is_some() {
            texture
        } else {
            drawn_texture
        };
        let glow = cape
            .and_then(|c| sprites.get(c))
            .is_none()
            .then(|| {
                let emissive = self
                    .res
                    .mob_data()
                    .emissive
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                emissive
                    .overlay(emissive_texture)
                    .and_then(|e| sprites.get(e))
                    .copied()
            })
            .flatten();
        if let Some(g) = glow {
            horizon_client::mobs::render::draw(
                model,
                base,
                &poses,
                [g.u0, g.v0, g.u1, g.v1],
                0xFFFF_FFFF,
                horizon_client::mobs::render::FULL_BRIGHT,
                0,
                out,
            );
        }
    }
    /// `CapeLayer` for a player wearing `chest`: no cape under an elytra's
    /// wings, and moved out over a chestplate.
    pub(in crate::game) fn player_cape_geometry(
        &self,
        m: &Mob,
        chest: Option<&str>,
        camera: glam::DVec3,
        partial: f32,
        light: u32,
        out: &mut Vec<horizon_client_render::render_geometry::Vertex>,
    ) {
        if horizon_client::mobs::stock_layer_mask::hidden_stock_layers()
            .contains(mod_api::StockLayer::Cape)
        {
            return;
        }
        let sprites = &self.gui.atlas.sprites;
        let rect = {
            let cem = self
                .res
                .mob_data()
                .cem
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let custom = (!cem.is_empty())
                .then(|| cem.layer_of("player#cape", m))
                .flatten();
            custom
                .and_then(|c| {
                    m.cape
                        .as_deref()
                        .and_then(|cape| c.texture_for(cape))
                        .and_then(|texture| sprites.get(texture))
                })
                .or_else(|| m.cape.as_deref().and_then(|c| sprites.get(c)))
                .map(|r| [r.u0, r.v0, r.u1, r.v1])
        };
        let Some(rect) = rect else {
            return;
        };
        if m.is_invisible() {
            return;
        }
        // CapeLayer.hasLayer: the worn stack's own `equippable` asset.
        let items = self.res.items();
        // A mod's appearance for the chest slot moves or hides the cape as that item would.
        let bare = horizon_client::mobs::render::shown_appearance()
            .and(chest)
            .map(|item| horizon_client::items::ItemStack::new(item, 1));
        let worn = m
            .extra
            .slot_stack(horizon_items::equipment::CHEST)
            .filter(|s| chest == Some(&*s.item))
            .or(bare.as_ref())
            .map(|s| horizon_client::mobs::render::drawn_armor(1, s));
        let equippable = match worn.as_deref() {
            Some(s) => horizon_client::item_sync::equippable(s, items),
            None => chest.and_then(|item| horizon_client::item_sync::item_equippable(item, items)),
        };
        let layers = equippable
            .filter(|e| e.slot == "chest")
            .and_then(|e| e.asset_id)
            .and_then(|asset| self.armor_stand_assets.equipment.get(&asset));
        if layers.is_some_and(|k| k.contains_key("wings")) {
            return;
        }
        let mut base = horizon_client::mobs::render::base_transform(m, partial, camera);
        if layers.is_some_and(|k| k.contains_key("humanoid")) {
            base *= glam::Mat4::from_translation(glam::Vec3::new(0.0, -0.053125, 0.06875));
        }
        horizon_client::mobs::render::cape(
            m,
            partial,
            base,
            rect,
            light,
            self.res.mob_data(),
            &|name| sprites.get(name).map(|r| [r.u0, r.v0, r.u1, r.v1]),
            out,
        );
    }
    /// `Deadmau5EarsLayer` (`AbstractClientPlayer.showExtraEars`): the ears
    /// of a player whose profile name is `deadmau5`, in the player's skin.
    pub(in crate::game) fn player_ears_geometry(
        &self,
        m: &Mob,
        name: &str,
        camera: glam::DVec3,
        partial: f32,
        light: u32,
        out: &mut Vec<horizon_client_render::render_geometry::Vertex>,
    ) {
        if name != "deadmau5"
            || horizon_client::mobs::stock_layer_mask::hidden_stock_layers()
                .contains(mod_api::StockLayer::Deadmau5Ears)
        {
            return;
        }
        let (uv, dynamic_handle) = if let Some((handle, _)) = m
            .skin
            .as_deref()
            .and_then(|s| self.dynamic_textures.lookup(s))
        {
            ([0.0, 0.0, 1.0, 1.0], Some(handle))
        } else {
            let sprites = &self.gui.atlas.sprites;
            // The body's own fallback: a skin with no sprite draws the default.
            let Some(rect) = m
                .skin
                .as_deref()
                .and_then(|s| sprites.get(s))
                .or_else(|| sprites.get(&m.kind.texture))
            else {
                return;
            };
            ([rect.u0, rect.v0, rect.u1, rect.v1], None)
        };
        let start = out.len();
        horizon_client::mobs::render::ears(
            m,
            partial,
            horizon_client::mobs::render::base_transform(m, partial, camera),
            uv,
            light,
            self.res.mob_data(),
            out,
        );
        if let Some(handle) = dynamic_handle {
            let glint_uv = horizon_client::gfx::encode_dynamic_texture_handle(handle);
            for v in &mut out[start..] {
                v.layer = (v.layer & !0xffff) | horizon_client::gfx::DYNAMIC_OPAQUE_OVERLAY;
                v.glint_uv = glint_uv;
            }
        }
    }
    /// Extract held-arm poses for this frame's draws: the local player model,
    /// then every humanoid mob and remote player (`AvatarRenderer.extractRenderState`
    /// and `HumanoidMobRenderer.extractRenderState`).
    pub(in crate::game) fn extract_arm_poses(&mut self) {
        self.extract_player_arm_poses();
        self.extract_remote_arm_poses();
    }
    /// Extract held-arm poses for the local player model before this frame's draws.
    pub(in crate::game) fn extract_player_arm_poses(&mut self) {
        if self.player_model.is_none() {
            return;
        }
        // One snapshot for the hook's stacks and the poses they select: a hand
        // filled between ticks (a creative number-key swap) is in the stacks
        // this frame, so the model's equipment mirrors them before
        // `humanoid_arm_poses` reads it, without advancing the model tick.
        let main = self.inventory[self.selected].clone();
        let off = self.offhand.clone();
        {
            let m = self.player_model.as_mut().unwrap();
            m.extra.set_main_hand_stack(main);
            m.extra
                .set_slot_stack(horizon_items::equipment::OFFHAND, off);
        }
        let poses = self.held_arm_poses_with_stacks(
            self.own_entity_id() as u32,
            self.player_model.as_ref().unwrap(),
            [self.selected, super::shield::OFFHAND_SLOT].map(|slot| self.stack_in(slot)),
        );
        self.player_model.as_mut().unwrap().extra.held_arm_pose = poses;
    }
    /// Decide in the render layer, fire with a ClientHost, then stage the answer
    /// on this frame's model. Stack snapshots are converted only with subscribers.
    pub(super) fn held_arm_poses(
        &self,
        entity_id: u32,
        m: &Mob,
    ) -> [Option<horizon_core::arm_pose::ArmPose>; 2] {
        self.held_arm_poses_with_stacks(
            entity_id,
            m,
            [
                horizon_items::equipment::MAINHAND,
                horizon_items::equipment::OFFHAND,
            ]
            .map(|slot| m.extra.slot_stack(slot)),
        )
    }

    fn held_arm_poses_with_stacks(
        &self,
        entity_id: u32,
        m: &Mob,
        stacks: [Option<&horizon_client::items::ItemStack>; 2],
    ) -> [Option<horizon_core::arm_pose::ArmPose>; 2] {
        use super::api_values::{TryIntoApi, TryIntoEngine};
        use horizon_client::mobs::anim::humanoid_arm_poses;
        let stacks =
            stacks.map(|stack| stack.filter(|s| s.count > 0 && &*s.item != "minecraft:air"));
        let mut poses = stacks.map(|stack| {
            stack
                .and_then(|s| self.items().get(&s.item))
                .and_then(|info| info.arm_pose)
        });
        if !mod_api::__private::listened(mod_api::HookId::GetArmPose) {
            return poses;
        }
        let [main_arm_pose, off_arm_pose] = humanoid_arm_poses(m, poses, m.anim.attack_anim);
        let api_stacks = stacks.map(|stack| stack.and_then(|stack| stack.try_into_api().ok()));
        let humanoid = mod_api::HumanoidRenderState {
            main_hand: api_stacks[0].as_ref(),
            off_hand: api_stacks[1].as_ref(),
            main_arm_left: m.main_arm_left(),
            use_hand: (m.extra.using_item > 0).then_some(if m.extra.using_off_hand {
                Hand::Off
            } else {
                Hand::Main
            }),
            ticks_using_item: m.extra.using_item,
            use_animation: m.extra.use_animation,
            main_arm_pose: main_arm_pose.try_into_api().unwrap(),
            off_arm_pose: off_arm_pose.try_into_api().unwrap(),
            is_swinging: m.is_swinging(),
        };
        for ((pose, stack), hand) in poses
            .iter_mut()
            .zip(api_stacks.iter().map(Option::as_ref))
            .zip(Hand::BOTH)
        {
            let Some(stack) = stack else {
                continue;
            };
            let mut answer = None;
            self.native_get_arm_pose(entity_id, hand, stack, &humanoid, &mut answer);
            if let Some(answer) = answer
                && let Ok(answer) = answer.try_into_engine(&())
            {
                *pose = Some(answer);
            }
        }
        self.transform_selected_arm_poses(m, &mut poses, humanoid);
        poses
    }
    /// The entity id the local player has on its server: the one it was
    /// given at login on a client, else the acting player's own.
    pub(in crate::game) fn own_entity_id(&self) -> i32 {
        self.remote.as_ref().map_or_else(
            || self.player.as_ref().map_or(0, |p| p.entity_id),
            |r| r.entity_id,
        )
    }
    /// `ArrowLayer` and `BeeStingerLayer` (`StuckInBodyLayer`) for a player:
    /// the arrows and bee stingers stuck in the body, placed from the entity
    /// id `id`.
    pub(in crate::game) fn stuck_in_body_geometry(
        &self,
        m: &Mob,
        id: i32,
        camera: glam::DVec3,
        partial: f32,
        light: u32,
        out: &mut Vec<horizon_client_render::render_geometry::Vertex>,
    ) {
        let hidden_stock = horizon_client::mobs::stock_layer_mask::hidden_stock_layers();
        let sprites = &self.gui.atlas.sprites;
        let layers = [
            (
                if hidden_stock.contains(mod_api::StockLayer::Arrow) {
                    0
                } else {
                    m.extra.stuck.arrows
                },
                false,
                self.arrow_model.as_ref(),
                "entity/projectiles/arrow",
            ),
            (
                if hidden_stock.contains(mod_api::StockLayer::BeeStinger) {
                    0
                } else {
                    m.extra.stuck.stingers
                },
                true,
                self.bee_stinger_model.as_ref(),
                "entity/bee/bee_stinger",
            ),
        ];
        for (count, on_surface, model, texture) in layers {
            let (true, Some(model), Some(rect)) = (count > 0, model, sprites.get(texture)) else {
                continue;
            };
            horizon_client::mobs::render::stuck_in_body(
                m,
                id,
                partial,
                camera,
                self.res.mob_data(),
                count,
                on_surface,
                model,
                [rect.u0, rect.v0, rect.u1, rect.v1],
                light,
                out,
            );
        }
    }
    /// `ParrotOnShoulderLayer`: the parrots the player keeps in its
    /// `ShoulderEntityLeft` and `ShoulderEntityRight` (game/mobs/shoulders.rs).
    pub(in crate::game) fn shoulder_parrots_geometry(
        &self,
        m: &Mob,
        camera: glam::DVec3,
        partial: f32,
        light: u32,
        out: &mut Vec<horizon_client_render::render_geometry::Vertex>,
    ) {
        if horizon_client::mobs::stock_layer_mask::hidden_stock_layers()
            .contains(mod_api::StockLayer::ParrotOnShoulder)
        {
            return;
        }
        let Some(parrot) = self.res.mob_types().get("minecraft:parrot") else {
            return;
        };
        let atlas = &self.gui.atlas;
        let lookup = |name: &str| atlas.sprites.get(name).map(|r| [r.u0, r.v0, r.u1, r.v1]);
        let base = horizon_client::mobs::render::base_transform(m, partial, camera);
        for left in [true, false] {
            if let Some(variant) = m.extra.shoulder_parrots[usize::from(!left)] {
                horizon_client::mobs::render::shoulder_parrot(
                    m, parrot, variant, left, partial, base, &lookup, light, out,
                );
            }
        }
    }
    /// `SpinAttackEffectLayer`: Riptide's two boxes turning around a spinning
    /// player (`SpinAttackEffectModel.setupAnim`).
    pub(in crate::game) fn spin_attack_geometry(
        &self,
        m: &Mob,
        camera: glam::DVec3,
        partial: f32,
        light: u32,
        out: &mut Vec<horizon_client_render::render_geometry::Vertex>,
    ) {
        if !m.extra.auto_spin_attack
            || horizon_client::mobs::stock_layer_mask::hidden_stock_layers()
                .contains(mod_api::StockLayer::SpinAttackEffect)
        {
            return;
        }
        let (Some(model), Some(rect)) = (
            self.res.spin_attack().as_ref(),
            self.gui.atlas.sprites.get("entity/trident/trident_riptide"),
        ) else {
            return;
        };
        let age = m.age as f32 + partial;
        horizon_client::mobs::render_model(
            model,
            horizon_client::mobs::render::base_transform(m, partial, camera),
            &|part| {
                let mut p = part.pose;
                if let Some(i) = part
                    .name
                    .strip_prefix("box")
                    .and_then(|i| i.parse::<u8>().ok())
                {
                    let angle = age * -(45.0 + f32::from(i + 1) * 5.0);
                    p[4] = wrap(angle).to_radians();
                }
                p
            },
            [rect.u0, rect.v0, rect.u1, rect.v1],
            light,
            0,
            out,
        );
    }
}

#[cfg(test)]
mod preview_tests {
    use super::*;
    #[test]
    #[ignore = "daily"]
    fn player_render_transform_uses_vanilla_avatar_scale() {
        let root = std::path::PathBuf::from(
            std::env::var_os("HORIZON_TEST_RESOURCES").expect("HORIZON_TEST_RESOURCES"),
        );
        let mut m = Mob::new(1, player_type(&root).unwrap(), Vec3::ZERO, 0.0);
        for (id, expected) in [("minecraft:player", 0.9375), ("minecraft:zombie", 1.0)] {
            Arc::make_mut(&mut m.kind).id = id.into();
            let transform =
                horizon_client::mobs::render::base_transform_at(&m, 1.0, glam::Mat4::IDENTITY);
            for axis in [glam::Vec3::X, glam::Vec3::Y, glam::Vec3::Z] {
                assert!((transform.transform_vector3(axis).length() - expected).abs() < 1e-6);
            }
        }
    }
}

#[cfg(test)]
#[path = "tests/mob_wings_tests.rs"]
mod mob_wings_tests;

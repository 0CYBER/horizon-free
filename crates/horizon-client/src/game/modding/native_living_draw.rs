//! A living entity a mod draws in the world: `BlockEntityDrawContext::draw_living` under a draw's
//! pose, `WorldDrawContext::draw_living` at a place. As `SpawnerRenderer` draws the mob in a spawner,
//! it is the type's renderer and layers alone: no name tag, shadow, flames or outline.
use super::{Game, native_block_entity_draw::BlockEntityDraw};
use glam::{DVec3, Mat4, Vec3};
use horizon_client::{
    block_entity_render::diffuse_lights,
    mesher::Vertex,
    mobs::{Mob, MobType},
    world_geometry::{self, WorldGeometry},
};
use horizon_core::nbt::Compound;
use mod_api::{GuiEntity, GuiEntityError, LivingDrawError, LivingPose, WorldLiving};
use std::{
    cell::{Cell, RefCell},
    sync::Arc,
};

/// How many entities made for `GuiEntity::Kind` are kept: a hall of statues in view draws each
/// of its own data every frame.
const KEPT: usize = 64;

/// An entity made for drawing from a type and its data.
struct Made {
    kind: String,
    data: Compound,
    mob: Mob,
}

/// Kept per thread, so a mob drawn every frame is made once and its buffer grows once.
#[derive(Default)]
struct Scratch {
    made: Vec<Made>,
    verts: Vec<Vertex>,
}

thread_local! {
    static SCRATCH: RefCell<Scratch> = RefCell::default();
    /// Whether such an entity is being drawn now.
    static NESTED: Cell<bool> = const { Cell::new(false) };
}

/// The one entity being drawn: while it lives another is refused, so a renderer or layer that
/// draws its own type ends.
struct Nested;

impl Nested {
    fn enter() -> Result<Self, LivingDrawError> {
        if NESTED.replace(true) {
            return Err(LivingDrawError::Nested);
        }
        Ok(Self)
    }
}

impl Drop for Nested {
    fn drop(&mut self) {
        NESTED.set(false);
    }
}

/// Stands `mob` as `pose` says, on foot, and gives the partial tick to draw it at.
fn stand(mob: &mut Mob, pose: &LivingPose) -> f32 {
    let partial = pose.age.fract();
    mob.previous = mob.position;
    mob.yaw = pose.body_yaw;
    mob.previous_yaw = pose.body_yaw;
    mob.body_yaw = pose.body_yaw;
    mob.previous_body_yaw = pose.body_yaw;
    mob.head_yaw = pose.head_yaw;
    mob.previous_head_yaw = pose.head_yaw;
    mob.head_pitch = pose.head_pitch;
    mob.previous_head_pitch = pose.head_pitch;
    // A rider's body follows its mount's and its legs don't walk.
    mob.extra.mount = None;
    mob.extra.passenger = false;
    mob.age = pose.age as u32;
    // `anim::walk_position` takes the rest of the tick off, then a baby's legs go 3 times as far.
    let stride = if mob.is_baby() { 3.0 } else { 1.0 };
    mob.limb_speed = pose.walk_speed;
    mob.previous_limb_speed = pose.walk_speed;
    mob.limb_position = pose.walk_position / stride + pose.walk_speed * (1.0 - partial);
    partial
}

impl Game<'_> {
    /// `BlockEntityDrawContext::draw_living`.
    pub(super) fn native_draw_living(
        &self,
        draw: &mut BlockEntityDraw,
        entity: &GuiEntity,
        pose: Option<LivingPose>,
    ) -> Result<(), LivingDrawError> {
        self.with_living(entity, pose, |game, mob, pose, verts| {
            game.pose_living(draw, mob, pose, verts)
        })
    }

    /// `WorldDrawContext::draw_living`: accepted whole or refused with the view unchanged.
    pub(super) fn native_world_draw_living(
        &self,
        draw: &mut WorldGeometry,
        entity: &GuiEntity,
        placement: &WorldLiving,
    ) -> Result<(), LivingDrawError> {
        let WorldLiving {
            origin,
            pose,
            scale,
            light,
            ..
        } = *placement;
        let at = (DVec3::from(origin) - DVec3::from(draw.camera())).as_vec3();
        if !at.is_finite() || !scale.is_finite() || scale <= 0.0 {
            return Err(LivingDrawError::BadPose);
        }
        self.with_living(entity, pose, |game, mob, pose, verts| {
            let (width, height, _) = mob.dims();
            // A model reaches out of its box: `EntityRenderer.shouldRender` grows it by 0.5.
            let reach = (width.max(height) as f32 + 0.5) * scale;
            let top = Vec3::splat(reach);
            if game
                .view_frustum
                .is_some_and(|view| !view.intersects(at - top, at + top))
            {
                return Ok(());
            }
            if !draw.living_room() {
                return Err(LivingDrawError::CapacityExceeded);
            }
            let block = origin.map(|c| c.floor() as i32);
            let light = light.map_or_else(
                || {
                    let light = game.world.light(block[0], block[1], block[2]);
                    (u32::from(light >> 4) * 16) | ((u32::from(light & 15) * 16) << 8)
                },
                world_geometry::pack_light,
            );
            let mut inner = BlockEntityDraw::posed(
                draw.partial(),
                game.world.game_time,
                light,
                block,
                Mat4::from_translation(at) * Mat4::from_scale(Vec3::splat(scale)),
                diffuse_lights(game.nether_lighting()),
                draw.take_living(),
            )
            .animated(game.animation_time());
            let start = inner.vertices_mut().len();
            let kind = mob.kind.clone();
            let drawn = game.pose_living(&mut inner, mob, pose, verts);
            draw.put_living(
                inner.into_vertices(),
                drawn.is_ok().then_some((start, kind)),
            );
            drawn
        })
    }

    /// Runs `draw` with the entity `entity` names, or its refusal. No other entity is drawn
    /// inside it.
    fn with_living(
        &self,
        entity: &GuiEntity,
        pose: Option<LivingPose>,
        draw: impl FnOnce(
            &Self,
            &mut Mob,
            Option<LivingPose>,
            &mut Vec<Vertex>,
        ) -> Result<(), LivingDrawError>,
    ) -> Result<(), LivingDrawError> {
        // A client's call: a logical server (the integrated server thread too) draws nothing.
        if self.is_logical_server() {
            return Err(GuiEntityError::Unavailable.into());
        }
        if pose.is_some_and(|pose| !pose.is_drawable()) {
            return Err(LivingDrawError::BadPose);
        }
        let _nested = Nested::enter()?;
        let mut scratch = SCRATCH.take();
        let Scratch { made, verts } = &mut scratch;
        let result = match entity {
            GuiEntity::Kind { kind, data } => {
                // A kept one still stands as the last draw left it.
                let pose = pose.or(Some(LivingPose::facing(0.0)));
                self.made_living(made, kind, data)
                    .map_err(LivingDrawError::from)
                    .and_then(|mob| draw(self, mob, pose, verts))
            }
            _ => self
                .prepare_gui_entity(entity)
                .map_err(LivingDrawError::from)
                .and_then(|mut mob| draw(self, &mut mob, pose, verts)),
        };
        SCRATCH.set(scratch);
        result
    }

    /// The kept entity of `kind` loaded from `data`, made now when there is none (or its type
    /// was replaced by a resource reload).
    fn made_living<'m>(
        &self,
        made: &'m mut Vec<Made>,
        kind: &str,
        data: &Compound,
    ) -> Result<&'m mut Mob, GuiEntityError> {
        let types = self.res.mob_types();
        let ty: &Arc<MobType> = types.get(kind).ok_or(GuiEntityError::UnknownType)?;
        let same = |m: &Made| m.kind == kind && m.data == *data && Arc::ptr_eq(&m.mob.kind, ty);
        let at = match made.iter().position(same) {
            Some(at) => at,
            None => {
                let mob = self.prepare_gui_entity(&GuiEntity::with_data(kind, data.clone()))?;
                if made.len() == KEPT {
                    made.remove(0);
                }
                made.push(Made {
                    kind: kind.into(),
                    data: data.clone(),
                    mob,
                });
                made.len() - 1
            }
        };
        Ok(&mut made[at].mob)
    }

    /// Adds `mob` standing on the origin of `draw`'s pose, whole or not at all.
    fn pose_living(
        &self,
        draw: &mut BlockEntityDraw,
        mob: &mut Mob,
        pose: Option<LivingPose>,
        verts: &mut Vec<Vertex>,
    ) -> Result<(), LivingDrawError> {
        let partial = match &pose {
            Some(pose) => stand(mob, pose),
            None => self.native_draw_partial(draw),
        };
        verts.clear();
        let feet = mob.presentation_pose().feet(partial);
        self.world_living_geometry(mob, partial, feet, draw.light(), verts);
        draw.append_living(verts)
    }
}

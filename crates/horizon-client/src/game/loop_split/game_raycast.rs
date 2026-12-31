//! Raycasting, camera aim/orientation, fluid picking, and player body synchronization.

use super::*;

pub(super) fn facing_offset(facing: &str) -> [i32; 3] {
    match facing {
        "north" => [0, 0, -1],
        "south" => [0, 0, 1],
        "west" => [-1, 0, 0],
        "east" => [1, 0, 0],
        "up" => [0, 1, 0],
        _ => [0, -1, 0],
    }
}
/// How far along `dir` (within `reach`) a ray from `eye` enters `b`.
pub(super) fn ray_box(eye: [f64; 3], dir: [f64; 3], reach: f64, b: Aabb) -> Option<f64> {
    let (min, max) = (b.min_position(), b.max_position());
    let (lo, hi) = ([min.x, min.y, min.z], [max.x, max.y, max.z]);
    let (mut t0, mut t1) = (0.0f64, reach);
    for a in 0..3 {
        if dir[a].abs() < 1e-9 {
            if eye[a] < lo[a] || eye[a] > hi[a] {
                return None;
            }
            continue;
        }
        let (mut ta, mut tb) = ((lo[a] - eye[a]) / dir[a], (hi[a] - eye[a]) / dir[a]);
        if ta > tb {
            std::mem::swap(&mut ta, &mut tb);
        }
        t0 = t0.max(ta);
        t1 = t1.min(tb);
    }
    (t0 <= t1).then_some(t0)
}
/// `Entity.calculateViewVector`: float radians through `Mth.sin` and `Mth.cos`,
/// vanilla's 65536-entry table.
pub(super) fn pick_view_vector(yaw: f32, pitch: f32) -> [f64; 3] {
    view_vector(yaw, pitch)
}
pub(super) fn view_vector(yaw: f32, pitch: f32) -> [f64; 3] {
    let v = horizon_world::view_direction::view_vector(pitch, yaw);
    [v.x, v.y, v.z]
}
/// `Level.canHaveWeather`: sky light, no ceiling, and not the End (the one
/// level the rule names by id).
pub(super) fn level_can_have_weather(sky_light: bool, has_ceiling: bool, is_end: bool) -> bool {
    sky_light && !has_ceiling && !is_end
}
/// `Camera.setRotation` (`rotationYXZ(π - yaw, -pitch, 0)`) for the player's
/// view, turned round in third-person front view (`Camera.update`).
pub(super) fn camera_rotation(
    camera_type: horizon_client::camera::CameraType,
    yaw: f32,
    pitch: f32,
) -> glam::Quat {
    let (view_yaw, view_pitch) =
        if camera_type == horizon_client::camera::CameraType::ThirdPersonFront {
            (yaw + 180.0, -pitch)
        } else {
            (yaw, pitch)
        };
    glam::Quat::from_euler(
        glam::EulerRot::YXZ,
        std::f32::consts::PI - view_yaw.to_radians(),
        -view_pitch.to_radians(),
        0.0,
    )
}
/// `Camera.setRotation(yaw, pitch, roll)`'s last turn, `rotationYXZ`'s `-roll`, on a camera
/// rotation: what a mod's roll (`native_camera_roll`) does to what faces the camera. The
/// conjugate is `camera::view_roll(roll)` in front of the view.
pub(super) fn rolled_camera(rotation: glam::Quat, roll: f32) -> glam::Quat {
    if roll == 0.0 {
        rotation
    } else {
        rotation * glam::Quat::from_rotation_z(-roll.to_radians())
    }
}

/// The right and left arms of a player model layer (`PlayerModel.rightArm`
/// and `leftArm`, with their sleeves).
pub(super) fn player_arms(
    root: &std::path::Path,
    key: &str,
    document: Option<&horizon_client::mobs::EntityModelDocument>,
) -> [Option<horizon_client::mobs::Part>; 2] {
    let model = match document {
        Some(document) => document.model(key),
        None => horizon_client::mobs::load_model(root, key),
    };
    ["right_arm", "left_arm"].map(|name| {
        model
            .as_ref()
            .and_then(|m| m.children.iter().find(|c| c.name == name).cloned())
    })
}

/// Where a ray entering `pos` first meets the block's outline boxes, if it
/// does: a hollow block (torch, fence, flower) lets the ray through.
pub(super) fn outline_stop(
    origin: [f64; 3],
    dir: [f64; 3],
    reach: f64,
    pos: [i32; 3],
    face: [i32; 3],
    boxes: impl FnOnce() -> Vec<[f64; 6]>,
) -> Option<Hit> {
    let (t, face) = interaction_shapes::entry(origin, dir, &boxes(), reach, face)?;
    Some(Hit {
        pos,
        face,
        point: std::array::from_fn(|i| origin[i] + dir[i] * t),
        inside: false,
    })
}
/// `VoxelShape.clip` of a fluid source's shape for a ray that starts in the
/// source's own block `cell`: the face and point it hits, in `pick_fluid`'s
/// `Hit` terms. The shape is `height` tall (`fluid_shape_height`). A start inside the shape
/// (tested 1e-7 of the way along) hits at the start, on the face opposite
/// `Direction.getApproximateNearest(dir)`; from above it, a ray going down
/// enters through the top while still in this block.
pub(super) fn clip_start_source(
    eye: [f64; 3],
    dir: [f64; 3],
    reach: f64,
    cell: [i32; 3],
    height: f64,
) -> Option<([i32; 3], [f64; 3])> {
    let probe_y = eye[1] + dir[1] * reach * 1.0e-7;
    if probe_y - f64::from(cell[1]) < height {
        // Direction.values() order; the first of equal dot products wins.
        let normals: [[i32; 3]; 6] = [
            [0, -1, 0],
            [0, 1, 0],
            [0, 0, -1],
            [0, 0, 1],
            [-1, 0, 0],
            [1, 0, 0],
        ];
        let mut nearest = normals[2];
        let mut best = f64::NEG_INFINITY;
        for n in normals {
            let dot =
                f64::from(n[0]) * dir[0] + f64::from(n[1]) * dir[1] + f64::from(n[2]) * dir[2];
            if dot > best {
                best = dot;
                nearest = n;
            }
        }
        return Some((nearest.map(|v| -v), eye));
    }
    if dir[1] >= 0.0 {
        return None;
    }
    let t = (f64::from(cell[1]) + height - eye[1]) / dir[1];
    if t > reach {
        return None;
    }
    let point = [
        eye[0] + dir[0] * t,
        eye[1] + dir[1] * t,
        eye[2] + dir[2] * t,
    ];
    (point[0].floor() as i32 == cell[0] && point[2].floor() as i32 == cell[2])
        .then_some(([0, 1, 0], point))
}

impl Game<'_> {
    /// The level in place, by the identifier it is actually named: a remote
    /// client's level as its server named it, else this game's dimension
    /// (`Dim::id` already names a custom dimension). `MobWorld.level` asks
    /// this, so a `GlobalPos` a mob records here keeps a custom level
    /// distinct from the overworld instead of aliasing it.
    pub(super) fn level_key(&self) -> horizon_core::LevelKey {
        let level = self
            .remote
            .as_ref()
            .map(|r| r.level.as_str())
            .filter(|level| !level.is_empty())
            .unwrap_or_else(|| self.dim.id());
        horizon_core::LevelKey::parse(level)
            .ok()
            .filter(|key| !key.path().is_empty())
            .unwrap_or(horizon_core::LevelKey::OVERWORLD)
    }
    /// The level's dimension type: a mod's or a data pack's own when it has one, else the
    /// built-in level's.
    pub(super) fn dimension_type(&self) -> &horizon_world::dimension_type::DimensionFacts {
        // A client of a server has the facts its server sent for the level, which are its own,
        // not the table the server's levels (in this process, for an integrated server) read.
        if let Some(facts) = self.remote.as_ref().and_then(|r| r.level_facts.as_deref()) {
            return facts;
        }
        // Else the level the server named, whether or not the client has the mod that
        // registered it (`self.dim` is then the Overworld).
        let level = self
            .remote
            .as_ref()
            .map(|r| r.level.as_str())
            .filter(|level| !level.is_empty())
            .unwrap_or_else(|| self.dim.id());
        self.dimension_facts_for(
            horizon_core::LevelKey::parse(level).unwrap_or(horizon_core::LevelKey::OVERWORLD),
        )
    }
    /// A client only knows its current level's type; other keys use built-in defaults.
    pub(super) fn dimension_facts_for(
        &self,
        key: horizon_core::LevelKey,
    ) -> &horizon_world::dimension_type::DimensionFacts {
        use horizon_world::dimension_type::DimensionFacts;
        if let Some(remote) = &self.remote {
            if horizon_core::LevelKey::parse(&remote.level).ok() == Some(key)
                && let Some(facts) = remote.level_facts.as_deref()
            {
                return facts;
            }
            DimensionFacts::of_builtin_level(key)
        } else {
            DimensionFacts::of_level(key)
        }
    }
    pub(super) fn dimension_type_of(
        &self,
        dim: Dim,
    ) -> &'static horizon_world::dimension_type::DimensionFacts {
        horizon_world::dimension_type::DimensionFacts::of_level(
            horizon_core::LevelKey::parse(dim.id()).unwrap_or(horizon_core::LevelKey::OVERWORLD),
        )
    }
    pub(super) fn eye_position(&self) -> Option<[f64; 3]> {
        let p = self.player.as_ref()?;
        Some([
            p.position.x,
            p.position.y + f64::from(p.dimensions.eye_height),
            p.position.z,
        ])
    }
    /// The camera entity's eyes (`Minecraft.getCameraEntity().getEyePosition()`):
    /// the spectated entity's while a server camera holds another entity, the
    /// local player's otherwise — including a camera naming the player itself,
    /// which `remote_set_camera` clears back onto the player.
    pub(super) fn camera_eye_position(&self) -> Option<[f64; 3]> {
        if let Some(e) = self.spectated_camera_snapshot() {
            let [x, y, z] = e.position;
            return Some([x, y + f64::from(e.eye_height), z]);
        }
        self.eye_position()
    }
    /// Where targeting starts and points: the eyes along the view. Every
    /// crosshair target (blocks, fluids, entities, mod raycasts) is found
    /// along this ray, so a tracked controller can stand in for it. It leads
    /// to the entity a mod aimed the crosshair at (`client_crosshair`).
    pub(super) fn aim(&self) -> Option<([f64; 3], [f64; 3])> {
        let (eye, dir) = self.view_aim()?;
        Some((eye, self.crosshair_direction(eye).unwrap_or(dir)))
    }
    /// [`Self::aim`] along the view itself, whatever a mod aimed the crosshair at: the ray of
    /// an item that traces its own (`Item.getPlayerPOVHitResult`).
    pub(super) fn view_aim(&self) -> Option<([f64; 3], [f64; 3])> {
        // Minecraft.pick: from the camera entity's eyes along its view
        // (LivingEntity.getViewYRot: the head's yaw).
        if let Some(e) = self.spectated_camera_snapshot() {
            let [x, y, z] = e.position;
            let eye = [x, y + f64::from(e.eye_height), z];
            return Some((eye, pick_view_vector(e.y_rot, e.x_rot)));
        }
        Some((self.eye_position()?, pick_view_vector(self.yaw, self.pitch)))
    }
    /// `Player.blockInteractionRange`: the block pick's and mining's reach.
    pub(super) fn reach(&self) -> f64 {
        self.block_interaction_range()
    }
    /// Outline shapes that depend on more than the block state, as one box
    /// in block space: `LightBlock` and `ScaffoldingBlock.getShape` are a full
    /// block while the main hand holds the block's own item
    /// (`CollisionContext.isHoldingItem`), and `ShulkerBoxBlock.getShape`
    /// grows with the lid (`ShulkerBoxBlockEntity.getBoundingBox`).
    pub(super) fn context_outline(
        &self,
        world: &World,
        pos: [i32; 3],
        state: BlockStateId,
        player_context: bool,
        anims: &horizon_client::block_entity_anim::BlockEntityAnims,
    ) -> Option<[f64; 6]> {
        let name = &self.res.facts().get(state).name;
        if matches!(&**name, "minecraft:light" | "minecraft:scaffolding") {
            return (player_context && self.held().is_some_and(|s| *s.item == **name))
                .then_some([0.0, 0.0, 0.0, 1.0, 1.0, 1.0]);
        }
        if !self.res.behaviours().is_shulker_box(state) {
            return None;
        }
        // A ghost marked for targeting is drawn at rest, whatever lid the block it covers has.
        let progress = if world.targeted_ghost_at(pos) == Some(state) {
            0.0
        } else {
            anims.shulkers.get(&pos).map_or(0.0, |s| s.progress)
        };
        let facing = self
            .pack
            .assets
            .registry
            .state(state)
            .and_then(|s| s.properties.get("facing").cloned());
        let d = facing_offset(facing.as_deref().unwrap_or("up"));
        let mut b = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        for a in 0..3 {
            match d[a] {
                1 => b[a + 3] += 0.5 * f64::from(progress),
                -1 => b[a] -= 0.5 * f64::from(progress),
                _ => {}
            }
        }
        Some(b)
    }
    pub(super) fn outline_context_kind(
        &self,
    ) -> horizon_world::collision_context::EntityContextKind {
        if self.spectated_camera_snapshot().is_some() {
            horizon_world::collision_context::EntityContextKind::Living
        } else {
            horizon_world::collision_context::EntityContextKind::Player
        }
    }
    /// A block's outline boxes in world space (`getShape` plus the random offset).
    pub(super) fn outline_boxes(&self, pos: [i32; 3]) -> Vec<[f64; 6]> {
        self.outline_boxes_in_context(&self.world, &self.be_anims, pos, true)
    }
    pub(super) fn outline_boxes_in_context(
        &self,
        world: &World,
        anims: &horizon_client::block_entity_anim::BlockEntityAnims,
        pos: [i32; 3],
        player_context: bool,
    ) -> Vec<[f64; 6]> {
        self.outline_boxes_iter(
            world,
            world.block(pos[0], pos[1], pos[2]),
            anims,
            pos,
            player_context,
        )
        .collect()
    }
    /// The declared outline uses vanilla's inside-ray test and interaction override.
    pub(super) fn clip_declared_outline(
        &self,
        state: BlockStateId,
        pos: [i32; 3],
        origin: [f64; 3],
        dir: [f64; 3],
        reach: f64,
    ) -> Option<Hit> {
        use std::borrow::Cow;
        let facts = self.res.facts().get(state);
        let cached = self.collision.cached_shapes();
        let shape = cached.context_outline_shape(state, self.outline_context_kind());
        // A published outline is used as built, exactly where it was published: no offset.
        let published = self.published_shapes(state, pos);
        let boxes: Cow<'_, [Aabb]> = if let Some(published) = published {
            Cow::Borrowed(published.outline_shape().boxes())
        } else if let Some(shape) = shape {
            Cow::Borrowed(shape.boxes())
        } else if let Some(b) = self.context_outline(&self.world, pos, state, true, &self.be_anims)
        {
            Cow::Owned(vec![Aabb::new(
                Vec3::new(b[0], b[1], b[2]),
                Vec3::new(b[3], b[4], b[5]),
            )])
        } else {
            Cow::Owned(
                facts
                    .outline
                    .iter()
                    .map(|b| Aabb::new(Vec3::new(b[0], b[1], b[2]), Vec3::new(b[3], b[4], b[5])))
                    .collect(),
            )
        };
        let offset = if facts.outline_offset && published.is_none() {
            self.pack
                .context
                .tables
                .offset(state, pos[0], pos[2])
                .unwrap_or([0.; 3])
        } else {
            [0.; 3]
        };
        let offset = Vec3::new(offset[0], offset[1], offset[2]);
        let interaction: Cow<'_, [Aabb]> = if let Some(shape) = cached.interaction_shape(state) {
            Cow::Borrowed(shape.boxes())
        } else {
            let facing = self
                .pack
                .assets
                .registry
                .state(state)
                .and_then(|s| s.properties.get("facing"))
                .map(String::as_str);
            Cow::Owned(
                interaction_shapes::boxes(&facts.name, facing)
                    .into_iter()
                    .map(|b| Aabb::new(Vec3::new(b[0], b[1], b[2]), Vec3::new(b[3], b[4], b[5])))
                    .collect(),
            )
        };
        let start = Vec3::new(origin[0], origin[1], origin[2]);
        let end = Vec3::new(
            origin[0] + dir[0] * reach,
            origin[1] + dir[1] * reach,
            origin[2] + dir[2] * reach,
        );
        let hit = horizon_world::interaction_shapes::clip_with_interaction_override(
            boxes.iter().map(|b| b.move_by(offset)),
            interaction.iter().copied(),
            start,
            end,
            BlockPos::new(pos[0], pos[1], pos[2]),
        )?;
        Some(Hit::from_block_hit(pos, &hit))
    }
    /// Voxel traversal against non-air, non-fluid blocks, clipped against
    /// each block's outline shape (`BlockGetter.clip` with `ClipContext.Block.OUTLINE`).
    pub(super) fn pick(&self) -> Option<Hit> {
        // A guest of a hosted world acts on the block their client targeted.
        if let Some(hit) = self.forced_hit {
            return Some(hit);
        }
        if let Some(hit) = self.crosshair_answer_hit() {
            return hit;
        }
        if let client_targeting::Pick::Fixed(hit) = self.crosshair.block.get() {
            return hit;
        }
        let (origin, dir) = self.aim()?;
        // GameRenderer.pick: the block ray runs out to the larger of the two
        // interaction ranges; filterHitResult then drops a hit past the block's.
        let block_reach = self.block_interaction_range();
        let entity_reach = self.entity_interaction_range();
        self.clip_targeting_ray(origin, dir, block_reach.max(entity_reach))
            .filter(|hit| {
                let distance: [f64; 3] = std::array::from_fn(|i| hit.point[i] - origin[i]);
                distance.iter().map(|v| v * v).sum::<f64>() <= block_reach.powi(2)
            })
    }
    /// The first block outline hit within `reach` along the unit `dir`.
    pub(super) fn clip_ray(&self, origin: [f64; 3], dir: [f64; 3], reach: f64) -> Option<Hit> {
        self.clip_ray_fluids(origin, dir, reach, false)
    }
    /// Skip the shared push-out query for spectators and passengers.
    pub(super) fn closest_space_nudge(&self, mod_boxes: &[Aabb]) -> [Option<f64>; 2] {
        match self.player.as_ref() {
            Some(p) if !p.spectator && self.riding.is_none() => {
                closest_space_nudge(p, &self.world, self.mob_suffocation(), mod_boxes)
            }
            _ => [None; 2],
        }
    }
    /// What the window decides for its player's body every tick: the look
    /// (Player.travel steers sprint-swimming by the pitch), Auto Jump (LocalPlayer.sendPosition), the slowdown of an
    /// item in use (LocalPlayer.modifyInput), the helmet's Respiration
    /// (decreaseAirSupply), the wings, leather boots on powder snow
    /// (PowderSnowBlock.canEntityWalkOnPowderSnow), freeze-immune wear
    /// (LivingEntity.canFreeze), the dimension's FAST_LAVA, the sleeping
    /// pose and blindness (Player.isMobilityRestricted, which stops a sprint).
    pub(crate) fn sync_player_body(&mut self, mod_boxes: &[Aabb]) {
        let glider = self.glider_worn();
        let sleeping = self.sleeping.is_some();
        let item_in_use = self
            .using
            .and_then(|(slot, _)| {
                if slot == shield::OFFHAND_SLOT {
                    self.offhand.as_ref()
                } else {
                    self.inventory.get(slot)?.as_ref()
                }
            })
            .map(|s| s.use_slowdown(self.items().get(&s.item)));
        let item_use_speed = item_in_use.map(|(speed, _)| speed);
        let item_use_slows_sprint = item_in_use.is_some_and(|(_, slows)| slows);
        let respiration = self.armor[0]
            .as_ref()
            .map_or(0, |s| s.enchantment_level("minecraft:respiration") as i32);
        let leather_boots = worn_boots::leather_boots(&self.armor);
        let freeze_immune = self.wears_freeze_immune();
        let burn_immune = self.wears_burn_from_stepping_immunity();
        let breathes_under_water = self.player_breathes_under_water();
        let nudge = self.closest_space_nudge(mod_boxes);
        let fast_lava = self.dimension_type().fast_lava;
        let blind = self.potions.effects.get("blindness").is_some();
        let Some(player) = self.player.as_mut() else {
            return;
        };
        player.nudge = nudge;
        player.mobility_restricted = blind;
        player.yaw = self.yaw;
        player.pitch = self.pitch;
        player.auto_jump_enabled = self.settings.auto_jump;
        player.item_use_speed = item_use_speed;
        player.item_use_slows_sprint = item_use_slows_sprint;
        player.respiration = respiration;
        player.glider = glider;
        // A client of a server, the window's own integrated one included, takes
        // the glide's end from the server's flag alone (`DATA_SHARED_FLAGS_ID`,
        // applied by the SetEntityData handler): vanilla's LocalPlayer never
        // ends a glide itself.
        player.server_owns_glide = self.remote.is_some();
        let _ = player.set_sleeping(sleeping);
        player.leather_boots = leather_boots;
        player.freeze_immune = freeze_immune;
        player.burn_from_stepping_immune = burn_immune;
        player.breathes_under_water = breathes_under_water;
        player.fluids.fast_lava = fast_lava;
    }

    /// `Camera.setRotation`: the camera's orientation, turned round in
    /// third-person front view.
    pub(crate) fn camera_orientation(&self) -> glam::Quat {
        let rotation = match self.posed_rotation {
            // The frame's camera, already turned round in front view.
            Some((yaw, pitch)) => {
                camera_rotation(horizon_client::camera::CameraType::FirstPerson, yaw, pitch)
            }
            None => camera_rotation(self.camera_type, self.yaw, self.pitch),
        };
        rolled_camera(rotation, self.posed_roll)
    }

    /// Voxel traversal that also stops at fluid source blocks (bucket pick).
    pub(super) fn pick_fluid(&self) -> Option<Hit> {
        use horizon_core::geometry::{Vec3, traverse_blocks};
        let (origin, dir) = self.view_aim()?;
        let reach = self.reach();
        let end: [f64; 3] = std::array::from_fn(|i| origin[i] + dir[i] * reach);
        let [start, end] = [origin, end].map(|p| Vec3::new(p[0], p[1], p[2]));
        // The block before, for the face the ray enters by. `BlockGetter.traverseBlocks`
        // visits the block the ray starts in first: the eyes' own water, under water (#3787).
        let mut last: Option<[i32; 3]> = None;
        let hit = traverse_blocks(start, end, 1_000_000, |p| {
            let b = [p.x, p.y, p.z];
            let state = self.world.block(b[0], b[1], b[2]);
            let f = self.res.facts().get(state);
            let entered = last
                .replace(b)
                .map(|l| std::array::from_fn(|i| l[i] - b[i]));
            if f.fluid != Fluid::None && f.fluid_level == 8 && !f.fluid_falling {
                // `BlockGetter.clip` tests the fluid's shape along with the block's outline
                // (`pick`'s hit, which the callers compare): a ray through the gap of
                // waterlogged bars or a fence stops at the water in it.
                let height = self.fluid_shape_height(state, b);
                let Some(face) = entered else {
                    let (face, point) = clip_start_source(origin, dir, reach, b, height)?;
                    return Some(Hit {
                        pos: b,
                        face,
                        point,
                        // A start in the shape hits at the eyes.
                        inside: point == origin,
                    });
                };
                let [x, y, z] = b.map(f64::from);
                let shape = [x, y, z, x + 1.0, y + height, z + 1.0];
                outline_stop(origin, dir, reach, b, face, || vec![shape])
            } else if !self.res.facts().is_air(state) && f.fluid == Fluid::None {
                // `ClipContext.Block.OUTLINE`: the ray stops at the block's
                // outline, not its cell; it passes through the empty part
                // of a torch, a fence or a flower to the water behind.
                outline_stop(origin, dir, reach, b, entered?, || self.outline_boxes(b))
            } else {
                None
            }
        });
        hit.ok().flatten()
    }
    /// How tall the fluid's `FlowingFluid.getShape` is at `pos`. The game keeps the shape of
    /// each fluid state's first query, so a source first met under more water stays a whole
    /// block tall in the open, and one first met in the open stays 8/9 tall under water.
    pub(super) fn fluid_shape_height(&self, state: BlockStateId, pos: [i32; 3]) -> f64 {
        use horizon_client::motion::{FluidClip, FluidRayProvider};
        let fluids = &self.res.motion().fluids;
        let mut clip = FluidClip {
            world: &self.world,
            fluids: fluids.states(),
            water_tag: None,
            shapes: &fluids.shapes,
        };
        let at = horizon_core::position::BlockPos::new(pos[0], pos[1], pos[2]);
        clip.fluid_shape(fluids.fluid(state), at)
            .map_or(0.0, |shape| shape.max(horizon_core::geometry::Axis::Y))
    }
}

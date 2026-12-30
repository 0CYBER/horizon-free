//! `PistonMovingBlockEntity.moveCollidedEntities` and `moveStuckEntities` for
//! the entities the game moves itself: the players and the mobs. A lid's push
//! rides along: the shulker box's (`ShulkerBoxBlockEntity.moveCollidedEntities`,
//! `Entity.move(MoverType.SHULKER_BOX, …)`) and the shulker's
//! (`Shulker.onPeekAmountChange`, `MoverType.SHULKER`) take the one `lid_push`.
//!
//! The geometry is in [`horizon_world::piston_push`]; this file supplies the
//! bodies and applies the movement the way `Entity.move(MoverType.PISTON, …)`
//! does: limited to 0.51 blocks per tick per axis (`Entity.limitPistonMovement`),
//! then run through the block collision scan, so a pushed entity stops at a
//! wall instead of passing through it.
#[path = "piston_push/displace.rs"]
mod displace;
use super::{
    Game,
    entity::{Entity, EntityHandle, with_entity, with_entity_mut},
    minecarts::CartHit,
    move_gate::MoveWho,
};
use horizon_client::block_entity_anim::Shulker;
use horizon_client::collisions::{
    EntityCollisions, SceneCollisions, no_collision_empty, with_piston_noclip,
};
use horizon_client::mobs::Species;
use horizon_client::motion::MotionWorld;
use horizon_core::geometry::{Aabb, Axis, Direction, ShapeOp, Vec3, border::BorderGeometry};
use horizon_core::position::BlockPos;
use horizon_world::{
    block_collision_scan::BlockCollisionWorld, collision_context::CollisionContext,
    entity_move::MoverType, level::data::PushReaction::IgnoreEntity, level::pistons::MovingPiston,
    move_gate::MoveGate, piston_movement::PistonMovement, piston_push,
    world_movement::EntityMovementWorld,
};

/// What one piston asks for this tick: where it is, its state, and the progress
/// `moveCollidedEntities` runs at (before the tick stores it).
pub(super) type Push = (BlockPos, MovingPiston, f32);

/// `Entity.pistonDeltas` for bodies without their own accumulator. A list
/// slot can change during a tick and a late-assigned entity id may still be
/// zero, so key by join sequence. Guests without a motion body use their connection.
#[derive(Default)]
pub(super) struct PistonDeltas {
    tick: i64,
    moves: std::collections::HashMap<PistonBody, PistonMovement>,
}

#[derive(Hash, PartialEq, Eq)]
enum PistonBody {
    Listed(horizon_client::join_seq::JoinSeq),
    Guest(u32),
}

/// What one shulker box asks for this tick (`moveCollidedEntities`): where it
/// is, its facing as a 3D data value, and the lid box it swept
/// (`Shulker.getProgressDeltaAabb`).
pub(super) type ShulkerPush = ([i32; 3], u8, [f64; 6]);

/// What an opening lid pushes with: `Entity.move`'s mover, and for a
/// shulker's, whom it leaves out.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Lid {
    /// `ShulkerBoxBlockEntity.moveCollidedEntities` (`MoverType.SHULKER_BOX`).
    Box,
    /// `Shulker.onPeekAmountChange` of the shulker with this id
    /// (`MoverType.SHULKER`): it leaves out the shulkers, the bodies with
    /// `noPhysics` and those sharing its root vehicle (`isPassengerOfSameVehicle`).
    Shulker(u32),
}

impl Lid {
    fn mover(self) -> MoverType {
        match self {
            Lid::Box => MoverType::ShulkerBox,
            Lid::Shulker(_) => MoverType::Shulker,
        }
    }
    fn shulker(self) -> Option<u32> {
        match self {
            Lid::Box => None,
            Lid::Shulker(id) => Some(id),
        }
    }
}

/// The first position of each moving piston in `block_ticks.moving_pistons`
/// and in `World::moving_pistons`, taken before a tick's pushes.
#[derive(Default)]
struct PistonIndex {
    ticked: horizon_client::fast_hash::FxHashMap<BlockPos, usize>,
    drawn: horizon_client::fast_hash::FxHashMap<[i32; 3], usize>,
}

/// `Entity.getStepHeight` of each body, read before the push.
struct StepHeights {
    player: f32,
    guests: horizon_client::fast_hash::FxHashMap<u32, f32>,
}

/// What the push needs from one entity.
#[derive(Clone, Copy)]
struct Body {
    bounds: Aabb,
    position: Vec3,
    on_ground: bool,
    step_height: f32,
    /// Standing on the piston's own block (`Entity.isSupportedBy`).
    supported: bool,
}

impl Game<'_> {
    /// Push whatever this tick's moving pistons ran into, in the order the
    /// pistons ticked: vanilla pushes from each block entity's own tick, so a
    /// pushed entity collides with the moving blocks that ticked before it at
    /// their new progress and with the ones after it at their old one
    /// (`PistonMovingBlockEntity.getCollisionShape` reads `progress`). The
    /// collision view (`World::moving_pistons`, last synced before these
    /// ticks) takes each piston's new progress right after its own push: a
    /// TNT duper's TNT stops at the block that has not moved yet (#11399).
    pub(super) fn push_piston_entities(&mut self, pushes: Vec<Push>) {
        // Nothing pushed (the tick of almost every level): there is no body to read the step height
        // of, no push to run, and no vehicle pricked. Reading every guest's step height here cost a
        // visit of every player each tick.
        if pushes.is_empty() {
            return;
        }
        let mut pricked = Vec::new();
        self.push_piston_entities_in(pushes, &mut pricked);
        self.hurt_cactus_pricked_vehicles(pricked);
    }

    /// Carry vehicles pricked by cactus across split runs. The movement
    /// budget lives with the level, shared with `EntityRef::displace`.
    pub(super) fn push_piston_entities_in(&mut self, pushes: Vec<Push>, pricked: &mut Vec<u32>) {
        if pushes.is_empty() {
            return;
        }
        let steps = self.push_step_heights();
        // With a chunk alias a moving piston is kept at its stored position: it pushes at the
        // alias its players are at, or one beside a player at an alias pushed nothing.
        let stored: Vec<BlockPos> = pushes.iter().map(|push| push.0).collect();
        let mut pushes = pushes;
        let viewers = self.alias_viewers();
        if !viewers.is_empty() {
            for push in &mut pushes {
                let (x, y, z) = self.in_view(&viewers, (push.0.x, push.0.y, push.0.z));
                push.0 = BlockPos::new(x, y, z);
            }
        }
        let targets = self.piston_push_targets(&pushes, &steps);
        let index = self.piston_index();
        for (push, pos) in pushes.into_iter().zip(stored) {
            self.push_for_piston(push, &targets, &steps, pricked);
            self.advance_piston_collision(pos, &index);
        }
    }

    fn piston_index(&self) -> PistonIndex {
        // Where each moving piston first sits in both lists, so a clock of a
        // thousand pistons doesn't scan them a thousand times a tick.
        let mut index = PistonIndex::default();
        for (i, (p, _)) in self.block_ticks.moving_pistons.iter().enumerate() {
            index.ticked.entry(*p).or_insert(i);
        }
        for (i, (p, _)) in self.world.moving_pistons.iter().enumerate() {
            index.drawn.entry(*p).or_insert(i);
        }
        index
    }

    /// `Minecraft.tick`: `ClientLevel.tickBlockEntities` pushes every colliding
    /// entity (local player and other bodies interleaved in per-piston ticker
    /// order) after `ClientLevel.tickEntities` and before `LocalPlayer.sendChanges`.
    pub(super) fn push_remote_piston_entities(&mut self) -> horizon_client::Result<()> {
        let pushes = std::mem::take(&mut self.block_ticks.piston_pushes);
        if pushes.is_empty() {
            return Ok(());
        }
        let steps = self.push_step_heights();
        let targets = self.piston_push_targets(&pushes, &steps);
        if !targets.is_empty() {
            let mut pricked = Vec::new();
            let index = self.piston_index();
            for push in pushes {
                self.sweep_piston(
                    push,
                    &targets,
                    &steps,
                    |game, target, body, delta, direction| {
                        if target == MoveWho::Player {
                            with_piston_noclip(direction, || game.piston_move_player(delta))
                        } else {
                            game.move_pushed(
                                target,
                                body.bounds,
                                [body.position.x, body.position.z],
                                body.step_height,
                                body.on_ground,
                                delta,
                                direction,
                                &mut pricked,
                            );
                            Ok(())
                        }
                    },
                )?;
                self.advance_piston_collision(push.0, &index);
            }
            self.hurt_cactus_pricked_vehicles(pricked);
            self.process_level_events()?;
        }
        self.sync_moving_pistons();
        Ok(())
    }

    fn piston_move_player(&mut self, movement: Vec3) -> horizon_client::Result<()> {
        let riding = self.riding.is_some();
        let entities = self.player_entity_collisions();
        let player = self.player.as_mut().expect("selected player");
        player.client_side = true;
        player.is_passenger = riding;
        let before = player.position;
        MotionWorld {
            entities: &entities,
            player,
            scene: &mut self.world,
            assets: &self.pack.assets,
            collision_binding: self.collision,
            resources: self.motion,
            health: &self.health_resources,
            loop_context: &self.loop_context,
            damage_hooks: &self.damage_hooks,
            tag_items: None,
            block_registries: None,
        }
        .piston_push(movement)?;
        let moved = before.vector_to(player.position);
        self.avatar.add_walked(moved.x as f32, moved.z as f32);
        // EntityRenderer.extractRenderState interpolates to the live position.
        // Shift only the endpoint, keeping the crouch offset and the walk cycle
        // already computed by LivingEntity.tick. Replay owns its own model.
        if !self.replay.playing()
            && let Some(model) = &mut self.player_model
        {
            model.position = model.position.add_vector(moved);
        }
        Ok(())
    }

    /// `moveEntityByPiston`'s `applyEffectsFromBlocks` for a boat or a
    /// minecart: every cactus its box touches on the way from `start` to
    /// `end` pricks it (`CactusBlock.entityInside`, `Entity.checkInsideBlocks`
    /// over the box less 1e-5), even when the push moved it nowhere. The hurt
    /// waits for the end of the tick's pushes, whose targets are found first.
    fn piston_cactus_contact(
        &self,
        target: MoveWho,
        start: Aabb,
        end: Aabb,
        pricked: &mut Vec<u32>,
    ) {
        let id = match target {
            MoveWho::Entity(EntityHandle::Boat(i)) => self.boats[i].id,
            MoveWho::Entity(EntityHandle::Cart(i)) => self.carts[i].id,
            _ => return,
        };
        let eps = f64::from(1.0e-5_f32);
        let (a, b) = (start.min_position(), end.min_position());
        let lo = Vec3::new(a.x.min(b.x), a.y.min(b.y), a.z.min(b.z));
        let (a, b) = (start.max_position(), end.max_position());
        let hi = Vec3::new(a.x.max(b.x), a.y.max(b.y), a.z.max(b.z));
        let facts = self.res.facts();
        for x in (lo.x + eps).floor() as i32..=(hi.x - eps).floor() as i32 {
            for y in (lo.y + eps).floor() as i32..=(hi.y - eps).floor() as i32 {
                for z in (lo.z + eps).floor() as i32..=(hi.z - eps).floor() as i32 {
                    if &*facts.get(self.world.block(x, y, z)).name == "minecraft:cactus" {
                        pricked.push(id);
                    }
                }
            }
        }
    }

    /// `Entity.hurt(cactus, 1)` for the vehicles `piston_cactus_contact`
    /// found, in the order of their pushes (`VehicleEntity.hurtServer`: one
    /// more point of damage; a vehicle a piston pushes in a chunk that does
    /// not tick entities never wears it off, so the fifth breaks it).
    pub(super) fn hurt_cactus_pricked_vehicles(&mut self, pricked: Vec<u32>) {
        for id in pricked {
            if let Some(i) = self.boats.iter().position(|b| b.id == id) {
                self.hurt_boat(i, 1.0, false);
            } else if let Some(i) = self.carts.iter().position(|c| c.id == id) {
                self.hurt_cart(i, 1.0, false, false, CartHit::default());
            }
        }
    }

    /// The bodies any of this tick's moving blocks can reach, in
    /// `push_targets` order. A moving block's box sits within a block of its
    /// position and sweeps at most one more, so every box a push tests (its
    /// search area, a honey block's sticky area) lies inside the block grown
    /// by 2. Only the pushed body moves during the pushes, so a body outside
    /// all of those at the start is never reached: its box is read once a
    /// tick instead of once per moving block.
    fn piston_push_targets(&self, pushes: &[Push], steps: &StepHeights) -> Vec<MoveWho> {
        let Some(reach) = pushes
            .iter()
            .map(|&(pos, ..)| piston_reach(pos))
            .reduce(|a, b| a.union_bounds(b))
        else {
            return Vec::new();
        };
        let at = pushes[0].0;
        self.push_targets()
            .filter(|&target| {
                self.push_body(target, Some(at), steps, true)
                    .is_some_and(|body| body.bounds.intersects(reach))
            })
            .collect()
    }

    /// `moveEntityByPiston`'s `applyEffectsFromBlocks(previousPos, position)`
    /// for projectile `i`: a cobweb (`WebBlock.entityInside`) or powder snow
    /// (`PowderSnowBlock.entityInside`) its box met on the way makes it stuck
    /// (`makeStuckInBlock`), the last one met deciding. A push moves along one
    /// axis, so the boxes it started and ended in cover the blocks it crossed.
    fn projectile_piston_block_effects(&mut self, i: usize, from: Vec3) {
        let p = &self.creatures.projectiles[i];
        // `Entity.isAffectedByBlocks`: nothing acts on an arrow without physics.
        if p.arrow.as_ref().is_some_and(|a| a.no_physics) {
            return;
        }
        let end = p.aabb();
        let offset = from.subtract(p.position);
        let start = end.move_by(offset);
        let (lo, hi) = (
            Vec3::new(
                start.min_position().x.min(end.min_position().x) + 1.0e-5,
                start.min_position().y.min(end.min_position().y) + 1.0e-5,
                start.min_position().z.min(end.min_position().z) + 1.0e-5,
            ),
            Vec3::new(
                start.max_position().x.max(end.max_position().x) - 1.0e-5,
                start.max_position().y.max(end.max_position().y) - 1.0e-5,
                start.max_position().z.max(end.max_position().z) - 1.0e-5,
            ),
        );
        let mut stuck = None;
        for x in lo.x.floor() as i32..=hi.x.floor() as i32 {
            for y in lo.y.floor() as i32..=hi.y.floor() as i32 {
                for z in lo.z.floor() as i32..=hi.z.floor() as i32 {
                    let name = &self.res.facts().get(self.world.block(x, y, z)).name;
                    if let Some(s) = horizon_client::projectiles::stuck_speed_of(name) {
                        stuck = Some(s);
                    }
                }
            }
        }
        if let Some(stuck) = stuck {
            self.creatures
                .projectiles
                .update(i, |p| p.stuck_speed = stuck);
        }
        // The honey (`HoneyBlock.entityInside`) and bubble columns
        // (`Projectile.onInsideBubbleColumn` / `onAboveBubbleColumn`) it went
        // through act on every projectile, arrows and llama spit included,
        // whatever its own tick applies: once each, in the sweep's order. A
        // stuck arrow isn't pushed by a column (`AbstractArrow`'s overrides
        // return when `isInGround`), as in its own tick.
        let stuck_arrow = self.creatures.projectiles[i]
            .arrow
            .as_ref()
            .is_some_and(|a| a.in_ground);
        {
            let (world, registry, facts, collision) = (
                &self.world,
                &self.pack.assets.registry,
                self.res.facts(),
                self.collision,
            );
            let tops = self.creatures.projectiles.update(i, |p| {
                p.bubble_surfaces.clear();
                p.bubble_columns_since(
                    from,
                    |at| {
                        horizon_client::motion::bubble_column_at(
                            world,
                            registry,
                            facts,
                            collision,
                            BlockPos::new(at[0], at[1], at[2]),
                        )
                        .map(|c| (c.drag, c.surface))
                    },
                    |at| {
                        &*facts.get(world.block(at[0], at[1], at[2])).name
                            == "minecraft:honey_block"
                    },
                    !stuck_arrow,
                );
                std::mem::take(&mut p.bubble_surfaces)
            });
            if self.remote.is_none() {
                for [x, y, z] in tops {
                    self.bubble_column_particles(BlockPos::new(x, y, z));
                }
            }
        }
    }

    /// `moveEntityByPiston`'s `applyEffectsFromBlocks` for the entity-sensing
    /// blocks (pressure plates, tripwires, buttons, detector rails): the ones
    /// the pushed box covered, from `start` to `end`, sense it during the push
    /// (`entityInside`). So a plate a push carried an entity onto powers its
    /// neighbours before the piston pushes the next entity; the tick's
    /// entity-inside pass would only see it after the pistons. A push moves
    /// along one axis, so its two boxes cover the blocks it crossed. A falling
    /// block breaks the frogspawn there.
    fn piston_block_triggers(&mut self, target: MoveWho, start: Aabb, end: Aabb) {
        let falling = matches!(target, MoveWho::Entity(EntityHandle::Falling(_)));
        let eps = 1.0e-5;
        let (a, b) = (start.min_position(), end.min_position());
        let lo = Vec3::new(a.x.min(b.x), a.y.min(b.y), a.z.min(b.z));
        let (a, b) = (start.max_position(), end.max_position());
        let hi = Vec3::new(a.x.max(b.x), a.y.max(b.y), a.z.max(b.z));
        let behaviours = self.res.behaviours();
        let mut sensing = Vec::new();
        let mut broken = Vec::new();
        for x in (lo.x + eps).floor() as i32..=(hi.x - eps).floor() as i32 {
            for y in (lo.y + eps).floor() as i32..=(hi.y - eps).floor() as i32 {
                for z in (lo.z + eps).floor() as i32..=(hi.z - eps).floor() as i32 {
                    let state = self.world.block(x, y, z);
                    if behaviours.senses_entities(state) {
                        sensing.push(BlockPos::new(x, y, z));
                    } else if falling && behaviours.breaks_for_falling_block(state) {
                        broken.push(BlockPos::new(x, y, z));
                    }
                }
            }
        }
        if !sensing.is_empty() {
            self.with_level(|b, level, ticks| {
                for pos in sensing {
                    b.entity_inside(level, ticks, pos);
                }
            });
        }
        if let MoveWho::Entity(EntityHandle::Falling(i)) = target
            && !broken.is_empty()
        {
            let f = self.falling[i].clone();
            self.falling_block_breaks(&f, broken);
        }
    }

    /// `Entity.collide`'s `getEntityCollisions` for a body a piston or a
    /// shulker lid pushes: the entities it can collide with
    /// (`canCollideWith`, which for every mover but a vehicle is
    /// `canBeCollidedWith`): a boat, a living shulker, a happy ghast held
    /// still. A pushed boat or minecart collides by `canVehicleCollide`
    /// instead, which this doesn't cover. Players take only the mod solids
    /// here; the ordinary player tick handles vanilla entity collisions.
    fn pushed_entity_colliders(&self, target: MoveWho) -> Vec<Aabb> {
        match target {
            MoveWho::Entity(EntityHandle::Boat(_) | EntityHandle::Cart(_)) => Vec::new(),
            MoveWho::Entity(handle) => {
                let own = with_entity!(self, handle, entity => Entity::bounds(entity));
                let mut boxes = self.item_entity_collisions();
                boxes.retain(|b| *b != own);
                boxes
            }
            MoveWho::Player => {
                let mut boxes = Vec::new();
                self.add_player_mod_boxes(&mut boxes, self.own_entity_id() as u32, self.riding);
                boxes
            }
            MoveWho::Guest(conn) => {
                let mut boxes = Vec::new();
                if let Some(g) = self.command_guest(conn) {
                    self.add_player_mod_boxes(&mut boxes, g.entity_id as u32, g.vehicle);
                }
                boxes
            }
        }
    }

    /// The collision view of the moving piston at `pos` takes the progress
    /// its tick gave it. One no longer moving keeps its entry until
    /// `sync_moving_pistons`.
    fn advance_piston_collision(&mut self, pos: BlockPos, index: &PistonIndex) {
        let ticked = &self.block_ticks.moving_pistons;
        // The index holds while the pushes leave both lists as they were;
        // otherwise the first match is searched for, as before.
        let found = index
            .ticked
            .get(&pos)
            .filter(|&&i| ticked.get(i).is_some_and(|(p, _)| *p == pos))
            .copied()
            .or_else(|| ticked.iter().position(|(p, _)| *p == pos));
        let Some(state) = found.map(|i| ticked[i].1.shape_state()) else {
            return;
        };
        let at = [pos.x, pos.y, pos.z];
        let drawn = &mut self.world.moving_pistons;
        let slot = index
            .drawn
            .get(&at)
            .filter(|&&i| drawn.get(i).is_some_and(|(p, _)| *p == at))
            .copied()
            .or_else(|| drawn.iter().position(|(p, _)| *p == at));
        if let Some(i) = slot {
            drawn[i].1 = state;
        }
    }

    /// `ShulkerBoxBlockEntity.moveCollidedEntities` for the bodies this game
    /// moves itself: every entity the sweeping lid box meets moves out along
    /// the box's facing by the box's own size plus 0.01, through [`Self::lid_push`].
    pub(super) fn push_shulker_entities(&mut self, pushes: Vec<ShulkerPush>) {
        for (_, facing, lid) in pushes {
            let (movement, area) = shulker_lid(facing, lid);
            self.lid_push(Lid::Box, area, movement);
        }
    }

    /// An opening lid's push, the one path the shulker box and the shulker
    /// share for every kind of entity: `Entity.move(mover, movement)` on each
    /// body the swept `area` meets (`getEntities`, which leaves out the
    /// spectators). The move is collided as a piston's is (`Entity.move` stops
    /// at the blocks, the world border and the entities a body collides
    /// with), without a piston's per-tick travel limit or its noclip; a
    /// `noPhysics` body moves the whole way. The local player takes the
    /// client's own move (`shulker_push_player`), an armor stand its own
    /// (`lid_shoves_armor_stand`), and a painting, an item frame or a cushion
    /// breaks (`lid_breaks_attached`).
    ///
    /// Not reached: the ender dragon is not in the walk (it is `noPhysics`
    /// anyway), nor is a leash knot, which here has no body of its own to
    /// remove; an item's `noPhysics` (set inside its own tick while it is
    /// stuck in a block) is not kept, so a stuck item is collided.
    pub(super) fn lid_push(&mut self, lid: Lid, area: Aabb, movement: Vec3) {
        let steps = self.push_step_heights();
        let root = self.lid_root(lid);
        // The armor stands' obstacles, built at the first stand the lid meets.
        let mut stand_grid = None;
        self.push_targets().for_each(|target| {
            let Some(body) = self.push_body(target, None, &steps, lid.shulker().is_none()) else {
                return;
            };
            if !body.bounds.intersects(area) {
                return;
            }
            let no_physics = match target {
                MoveWho::Entity(handle) => with_entity!(self, handle, entity => {
                    // The four kinds whose struct keeps no `noPhysics` field (a
                    // shulker bullet among them) hold a mod's write here.
                    let stored = self.persist.no_physics.get(&entity.id()).copied();
                    entity.no_physics(stored)
                }),
                _ => false,
            };
            if self.lid_spares(lid, root, target, no_physics) {
                return;
            }
            self.move_by_lid(lid, target, body, movement, no_physics, &mut stand_grid);
        });
        self.lid_breaks_attached(area, root);
    }

    /// An opening lid's push for the player this game moves itself, applied
    /// to its own body. A client owns its player's position (the server
    /// thread's guest included), so the push is the client's own
    /// `Entity.move`; the other bodies are the server's to push. A shulker's
    /// lid leaves the player out as `lid_push` does (`lid_spares`).
    pub(super) fn lid_push_local(&mut self, lid: Lid, area: Aabb, movement: Vec3) {
        let Some(player) = self.player.as_ref() else {
            return;
        };
        if player.spectator || !player.bounds().intersects(area) {
            return;
        }
        // A player's `noPhysics` is its spectating, checked above.
        if self.lid_spares(lid, self.lid_root(lid), MoveWho::Player, false) {
            return;
        }
        self.shulker_push_player(lid.mover(), movement);
    }

    /// [`Self::lid_push_local`] for this tick's shulker box lids.
    pub(super) fn push_shulker_local(&mut self, pushes: Vec<ShulkerPush>) {
        for (_, facing, lid) in pushes {
            let (movement, area) = shulker_lid(facing, lid);
            self.lid_push_local(Lid::Box, area, movement);
        }
    }

    /// The root vehicle of a shulker whose lid pushes, which the bodies
    /// sharing it are spared (`isPassengerOfSameVehicle`); none for a box.
    fn lid_root(&self, lid: Lid) -> Option<u32> {
        let id = lid.shulker()?;
        self.native_root_vehicle_id(id, super::commands::Target::Mob(id))
    }

    /// Whether a shulker's lid leaves a body it meets where it is: one with
    /// `noPhysics`, another shulker, or one riding the shulker's root
    /// vehicle `root`. A box's lid spares none of them.
    fn lid_spares(&self, lid: Lid, root: Option<u32>, target: MoveWho, no_physics: bool) -> bool {
        lid.shulker().is_some()
            && (no_physics
                || self.pushed_shulker(target)
                || root.is_some() && self.push_root(target) == root)
    }

    /// `BlockAttachedEntity.move`: a lid that moves a painting, an item frame
    /// (`ItemFrame.move`: not a fixed one) or a cushion breaks it on the
    /// server, `kill` then `dropItem(level, null)`, whichever lid it is. Only
    /// a cushion can be a shulker's root vehicle (`root`), which its lid spares.
    fn lid_breaks_attached(&mut self, area: Aabb, root: Option<u32>) {
        let meets = |(lo, hi): ([f64; 3], [f64; 3])| {
            Aabb::new(
                Vec3::new(lo[0], lo[1], lo[2]),
                Vec3::new(hi[0], hi[1], hi[2]),
            )
            .intersects(area)
        };
        let mut i = 0;
        while i < self.paintings.len() {
            // A painting a mod keeps stays at `i`.
            if !(meets(self.paintings[i].bounds()) && self.break_painting_by(i, false, None)) {
                i += 1;
            }
        }
        let mut i = 0;
        while i < self.item_frames.len() {
            let f = &self.item_frames[i];
            if f.fixed || !meets(f.bounds()) || !self.break_frame_by(i, None) {
                i += 1;
            }
        }
        let mut i = 0;
        while i < self.cushions.len() {
            let c = &self.cushions[i];
            if root == Some(c.id) || !meets(c.bounds()) {
                i += 1;
            } else {
                self.break_cushion_by(i, None);
            }
        }
    }

    /// Whether a pushed body is a shulker, which a shulker's lid leaves out.
    fn pushed_shulker(&self, target: MoveWho) -> bool {
        matches!(target, MoveWho::Entity(EntityHandle::Mob(i)) if self.mobs[i].species() == Species::Shulker)
    }

    /// The id of the lowest vehicle under a pushed body: its own when it
    /// rides nothing (only the players and the mobs ride here). Nothing rides
    /// a player, so a player riding nothing is no shulker's root: `None`.
    fn push_root(&self, target: MoveWho) -> Option<u32> {
        use super::commands::Target as Named;
        let vehicle_root = |v: u32| self.native_root_vehicle_id(v, Named::Mob(v));
        match target {
            MoveWho::Player => self.riding.and_then(vehicle_root),
            MoveWho::Guest(conn) => self.command_guest(conn)?.vehicle.and_then(vehicle_root),
            MoveWho::Entity(handle) => {
                let (id, named) =
                    with_entity!(self, handle, entity => (entity.id(), entity.selector_target()));
                match named {
                    Some(named) => self.native_root_vehicle_id(id, named),
                    None => Some(id),
                }
            }
        }
    }

    /// `Entity.move(SELF)` for an independently simulated non-player body.
    /// Like a lid push, this uses the family's position write after the
    /// ordinary world/border sweep; it has no piston movement budget.
    pub(super) fn move_unridden_entity(&mut self, handle: EntityHandle, delta: Vec3) -> bool {
        if !matches!(
            handle,
            EntityHandle::Mob(_)
                | EntityHandle::Item(_)
                | EntityHandle::Orb(_)
                | EntityHandle::Boat(_)
                | EntityHandle::Cart(_)
                | EntityHandle::ArmorStand(_)
                | EntityHandle::Tnt(_)
                | EntityHandle::Falling(_)
                | EntityHandle::Projectile(_)
                | EntityHandle::Rocket(_)
                | EntityHandle::Trident(_)
                | EntityHandle::General(_)
        ) {
            return false;
        }
        let (id, from, bounds, on_ground, step, no_physics, alive) = with_entity!(self, handle, entity => (
            entity.id(),
            entity.position(),
            Entity::bounds(entity),
            entity.on_ground(),
            entity.get_step_height(),
            entity.no_physics(self.persist.no_physics.get(&entity.id()).copied()),
            entity.is_alive(),
        ));
        if !alive
            || !self.ordered_live_passengers(id).is_empty()
            || matches!(handle, EntityHandle::General(_)) && self.seat_counts(id).1 != 0
        {
            return false;
        }
        let target = MoveWho::Entity(handle);
        let mut gate = self.entity_move(target, MoverType::SelfMovement, delta);
        let movement = gate.delta();
        let in_bounds = super::native_entity_moves::in_bounds;
        if gate.skipped() || !in_bounds(from.add_vector(movement).components()) {
            return false;
        }
        if no_physics {
            if let EntityHandle::Mob(i) = handle {
                let mob = &mut self.mobs[i];
                mob.horizontal_collision = false;
                mob.vertical_collision = false;
                mob.vertical_collision_below = false;
            }
            self.write_entity_displacement(handle, id, &mut gate, movement);
            return true;
        }
        let (stuck, fall) = with_entity!(self, handle, entity => (
            entity.stuck_multiplier(),
            entity.current_fall_distance(),
        ));
        let held = stuck.length_squared() > 1.0e-7;
        let movement = if held {
            movement.multiply(stuck)
        } else {
            movement
        };
        let step = match handle {
            EntityHandle::Mob(i) => self.mobs[i].max_up_step(&self.motion.attributes),
            _ => step,
        };
        let entities = match handle {
            EntityHandle::Boat(i) => self.boat_move_obstacles(&self.boats[i]),
            EntityHandle::Cart(i) => self.cart_entity_collisions(&self.carts[i]),
            _ => self.pushed_entity_colliders(target),
        };
        let scene = || SceneCollisions {
            world: &self.world,
            binding: self.collision,
            subject: None,
        };
        let Ok(moved) = pushed_movement(
            &mut gate,
            scene(),
            self.border.geometry(),
            [from.x, from.z],
            bounds,
            movement,
            step,
            on_ground,
            None,
            &entities,
        ) else {
            return false;
        };
        let length = moved.length_squared();
        let moved = if length > 1.0e-7 || movement.length_squared() - length < 1.0e-7 {
            moved
        } else {
            Vec3::ZERO
        };
        let position = from.add_vector(moved);
        if !in_bounds(position.components()) {
            return false;
        }
        let mut ground = horizon_world::ground_support::GroundState::default();
        if ground
            .check_support(true, bounds.move_by(moved), None, |area| {
                horizon_world::ground_support::find_supporting_block(
                    &mut scene(),
                    CollisionContext::position(position.y),
                    position,
                    area,
                    1_000_000,
                )
            })
            .is_err()
        {
            return false;
        }
        // A mod's explicit SELF displacement only spends an existing fall.
        // Follow the same axis order and body size as the ordinary block walk.
        let reset_fall = fall != 0.0 && {
            let broken = self.fall_break(
                horizon_world::entity_move::MovementRecord {
                    from,
                    to: position,
                    original: Some(movement),
                },
                |at| bounds.move_by(at.subtract(from)),
            );
            broken.reset || broken.water
        };
        let below = movement.y < 0.0 && movement.y != moved.y;
        let grounded = below || ground.supporting_block.is_some();
        // Only spend a pending multiplier once the whole sweep succeeded.
        with_entity_mut!(self, handle, entity => {
            if held && let Some(stuck) = entity.stuck_multiplier_mut() {
                *stuck = Vec3::ZERO;
                *entity.velocity_mut() = Vec3::ZERO;
            }
            if reset_fall {
                entity.reset_fall_distance();
            }
            entity.set_on_ground(grounded);
        });
        if let EntityHandle::Mob(i) = handle {
            let mob = &mut self.mobs[i];
            mob.supporting = ground.supporting_block.map(|b| [b.x, b.y, b.z]);
            mob.horizontal_collision = (movement.x - moved.x).abs() >= f64::from(1.0e-5_f32)
                || (movement.z - moved.z).abs() >= f64::from(1.0e-5_f32);
            mob.vertical_collision = movement.y != moved.y;
            mob.vertical_collision_below = below;
        }
        if moved != Vec3::ZERO {
            self.write_entity_displacement(handle, id, &mut gate, moved);
        }
        if let EntityHandle::Mob(i) = handle {
            if self.mobs[i].horizontal_collision || movement.y != moved.y {
                self.restitute_mob_move(i, movement, moved);
            }
        } else {
            self.restitute_piston(target, movement, moved);
        }
        true
    }

    fn write_entity_displacement(
        &mut self,
        handle: EntityHandle,
        id: u32,
        gate: &mut MoveGate,
        movement: Vec3,
    ) {
        with_entity_mut!(self, handle, entity => entity.move_entity(gate, movement));
        self.entity_section_moved_id(id);
    }

    /// `Entity.move(lid.mover(), movement)` for one body a lid pushes.
    fn move_by_lid(
        &mut self,
        lid: Lid,
        target: MoveWho,
        body: Body,
        movement: Vec3,
        no_physics: bool,
        stand_grid: &mut Option<horizon_client::entities::ObstacleGrid>,
    ) {
        if target == MoveWho::Player {
            self.shulker_push_player(lid.mover(), movement);
            return;
        }
        // Armor stands arm their gate in their own collided shove.
        if let MoveWho::Entity(EntityHandle::ArmorStand(i)) = target {
            self.lid_shoves_armor_stand(i, lid.shulker(), movement, stand_grid);
            return;
        }
        let mut gate = self.entity_move(target, lid.mover(), movement);
        if gate.skipped() {
            return;
        }
        let movement = gate.delta();
        // `Entity.move` with `noPhysics`: `setPos` the whole way.
        if no_physics {
            match target {
                MoveWho::Entity(EntityHandle::Mob(i)) => {
                    let mob = &mut self.mobs[i];
                    mob.horizontal_collision = false;
                    mob.vertical_collision = false;
                    mob.vertical_collision_below = false;
                }
                MoveWho::Guest(conn) => {
                    if let Some(host) = self.lan.as_mut() {
                        host.hub.update_guest(conn, |g| {
                            g.horizontal_collision = false;
                            g.vertical_collision = false;
                            g.vertical_collision_below = false;
                            if let Some(m) = g.motion.as_deref_mut() {
                                m.collision = Default::default();
                            }
                        });
                    }
                }
                _ => {}
            }
            self.apply_push(&mut gate, target, movement, None);
            return;
        }
        let entities = self.pushed_entity_colliders(target);
        let Ok(moved) = pushed_movement(
            &mut gate,
            SceneCollisions {
                world: &self.world,
                binding: self.collision,
                subject: None,
            },
            self.border.geometry(),
            [body.position.x, body.position.z],
            body.bounds,
            movement,
            // A lid's `Entity.move` steps and reads the ground flag.
            body.step_height,
            body.on_ground,
            None,
            &entities,
        ) else {
            return;
        };
        if moved.length_squared() > 0.0 {
            self.apply_push(&mut gate, target, moved, None);
        }
        self.set_pushed_on_ground(target, movement, moved);
        if let MoveWho::Entity(EntityHandle::Mob(i)) = target
            && self.is_unoccupied_server_mob(i)
            && self.mobs[i].no_ai
        {
            self.mobs[i].on_ground = movement.y < 0.0 && movement.y != moved.y;
        }
    }

    /// `Entity.move(mover, …)` for the local player pushed by a lid: ordinary move with
    /// collision/step/ground updates (`Entity.setOnGroundWithMovement`).
    fn shulker_push_player(&mut self, mover: MoverType, movement: Vec3) {
        let entities = self.player_entity_collisions();
        self.with_local_player_section_observer(|game| {
            if let Some(player) = game.player.as_mut() {
                let _ = MotionWorld {
                    entities: &entities,
                    player,
                    scene: &mut game.world,
                    assets: &game.pack.assets,
                    collision_binding: game.collision,
                    resources: game.motion,
                    health: &game.health_resources,
                    loop_context: &game.loop_context,
                    damage_hooks: &game.damage_hooks,
                    tag_items: Some(world_items!(game)),
                    block_registries: Some(&game.pack.block_registries),
                }
                .lid_push(mover, movement);
            }
        });
    }

    fn push_for_piston(
        &mut self,
        push: Push,
        targets: &[MoveWho],
        steps: &StepHeights,
        pricked: &mut Vec<u32>,
    ) {
        let Ok(()) = self.sweep_piston(
            push,
            targets,
            steps,
            |game, target, body, delta, direction| {
                game.move_pushed(
                    target,
                    body.bounds,
                    [body.position.x, body.position.z],
                    body.step_height,
                    body.on_ground,
                    delta,
                    direction,
                    pricked,
                );
                Ok::<_, std::convert::Infallible>(())
            },
        );
    }

    /// `PistonMovingBlockEntity.moveCollidedEntities` and `moveStuckEntities`.
    /// Each move uses its body's own physics, including the reverse correction.
    fn sweep_piston<E>(
        &mut self,
        (pos, piston, new_progress): Push,
        targets: &[MoveWho],
        steps: &StepHeights,
        mut move_by: impl FnMut(&mut Self, MoveWho, Body, Vec3, Direction) -> Result<(), E>,
    ) -> Result<(), E> {
        let delta_progress = f64::from(new_progress - piston.progress);
        if delta_progress <= 0.0 {
            return Ok(());
        }
        let Some(bindings) = self.collision.pistons() else {
            return Ok(());
        };
        let Ok(state) = bindings.collision_related_state(piston.shape_state()) else {
            return Ok(());
        };
        let mut scene = SceneCollisions {
            world: &self.world,
            binding: self.collision,
            subject: None,
        };
        let Ok(shape) = self
            .collision
            .collision_shape(&mut scene, state, [pos.x, pos.y, pos.z])
        else {
            return Ok(());
        };
        if shape.is_empty() {
            return Ok(());
        }
        let movement = piston.movement_direction();
        let boxes = shape.boxes();
        let facts = self.res.facts();
        let slime = &*facts.get(piston.moved_state).name == "minecraft:slime_block";
        let honey = &*facts.get(piston.moved_state).name == "minecraft:honey_block";
        // `moveStuckEntities` asks the moved state's own top for its box.
        let sticky_top = if honey {
            let mut scene = SceneCollisions {
                world: &self.world,
                binding: self.collision,
                subject: None,
            };
            self.collision
                .collision_shape(&mut scene, piston.moved_state, [pos.x, pos.y, pos.z])
                .ok()
                .and_then(|s| s.bounds())
                .map_or(0.0, |b| b.max_position().y)
        } else {
            0.0
        };

        let search = shape.bounds().map(|bounds| {
            piston_push::movement_search_area(
                piston_push::move_by_position_and_progress(pos, bounds, piston.shape_state()),
                movement,
                delta_progress,
            )
        });
        for &target in targets {
            let Some(body) = self.push_body(target, Some(pos), steps, true) else {
                continue;
            };
            // `level.getEntities(null, area)`: a body outside the search area
            // meets none of the boxes (each sweeps a slab inside it) and is
            // not on a slime block, so it is skipped before the box math.
            if search.is_some_and(|area| !area.intersects(body.bounds)) {
                continue;
            }
            let amount = piston_push::collided_amount(
                boxes,
                pos,
                piston.shape_state(),
                new_progress,
                movement,
                body.bounds,
            );
            if slime && search.is_some_and(|area| area.intersects(body.bounds)) {
                self.bounce(target, movement);
            }
            if amount > 0.0 {
                let step = piston_push::step_vector(movement);
                move_by(self, target, body, step.scale(amount), movement)?;
                // `fixEntityWithinPistonBase`: a retracting source piston drags
                // an entity that is still inside its own block.
                if !piston.extending
                    && piston.source
                    && let Some(after) = self.push_body(target, Some(pos), steps, true)
                    && let Some(fix) = piston_push::fix_within_piston_base(
                        pos,
                        after.bounds,
                        movement,
                        delta_progress,
                    )
                {
                    let back = piston_push::step_vector(movement.opposite());
                    move_by(self, target, after, back.scale(fix), movement)?;
                }
            }
        }
        // Vanilla selects honey passengers after all collided entities have moved.
        if honey && movement.normal()[1] == 0 {
            let area = piston_push::sticky_area(pos, piston.shape_state(), sticky_top);
            for &target in targets {
                let Some(body) = self.push_body(target, Some(pos), steps, true) else {
                    continue;
                };
                if piston_push::sticky_entity_selected(
                    area,
                    body.bounds,
                    horizon_world::level::data::PushReaction::PushPull,
                    body.on_ground,
                    body.supported,
                    body.position,
                ) {
                    move_by(
                        self,
                        target,
                        body,
                        piston_push::step_vector(movement).scale(delta_progress),
                        movement,
                    )?;
                }
            }
        }
        Ok(())
    }

    /// `Block.pushEntitiesUp(old, new, level, pos)` for the block now at `pos`
    /// (`FarmlandBlock.turnToBaseBlock`, `PathBlock.turnToBaseBlock`): every body
    /// touching the collision that the new state adds over `old` is lifted
    /// onto it with `teleportRelative`, no collision scan.
    pub(super) fn push_entities_up(
        &mut self,
        pos: BlockPos,
        old: horizon_world::registry::BlockStateId,
    ) {
        let new = self.world.block(pos.x, pos.y, pos.z);
        if new == old {
            return;
        }
        let at = [pos.x, pos.y, pos.z];
        let shape = |state| {
            let mut scene = SceneCollisions {
                world: &self.world,
                binding: self.collision,
                subject: None,
            };
            self.collision.collision_shape(&mut scene, state, at).ok()
        };
        let (Some(old_shape), Some(new_shape)) = (shape(old), shape(new)) else {
            return;
        };
        let Ok(added) = old_shape.join_unoptimized(&new_shape, ShapeOp::ONLY_SECOND) else {
            return;
        };
        let added = added.moved(Vec3::new(
            f64::from(pos.x),
            f64::from(pos.y),
            f64::from(pos.z),
        ));
        let Some(bounds) = added.bounds() else {
            return;
        };
        let steps = self.push_step_heights();
        for target in self.push_targets() {
            let Some(body) = self.push_body(target, Some(pos), &steps, true) else {
                continue;
            };
            if !body.bounds.intersects(bounds) {
                continue;
            }
            let dy = added.collide(Axis::Y, body.bounds.move_by(Vec3::new(0.0, 1.0, 0.0)), -1.0);
            // `teleportRelative`, a position assignment the design excludes
            // from `entity_move` (arismoko/horizon#2414): a pending gate, never armed.
            self.apply_push(
                &mut MoveGate::new(),
                target,
                Vec3::new(0.0, 1.0 + dy, 0.0),
                None,
            );
        }
    }

    /// `Entity.maxUpStep` for each body, read once: the attribute lookup
    /// needs the mutable body, and the push only needs the number.
    fn push_step_heights(&mut self) -> StepHeights {
        let player = self
            .player
            .as_mut()
            .and_then(|p| p.attribute("minecraft:step_height").ok())
            .map_or(0.6, |v| v as f32);
        let mut guests = horizon_client::fast_hash::FxHashMap::default();
        if let Some(host) = self.lan.as_ref() {
            guests.reserve(host.hub.guests.len());
            // A read: `PlayerMotion::attribute` takes `&self`, so no row is edited or noted written.
            for g in host.hub.guests.iter() {
                let step = g
                    .motion
                    .as_ref()
                    .and_then(|m| m.attribute("minecraft:step_height").ok())
                    .map_or(0.6, |v| v as f32);
                guests.insert(g.conn, step);
            }
        }
        StepHeights { player, guests }
    }

    /// The entities a moving block can run into: the window's player, the LAN
    /// guests in the level, then the mobs.
    fn push_targets(&self) -> impl Iterator<Item = MoveWho> + use<> {
        let player = self.player.is_some().then_some(MoveWho::Player);
        // Empty, and so unallocated, unless guests are here.
        let guests: Vec<MoveWho> = self.lan.as_ref().map_or_else(Vec::new, |host| {
            host.hub
                .guests
                .iter()
                .filter(|g| host.hub.here(g) && g.loaded && !g.dead)
                .map(|g| MoveWho::Guest(g.conn))
                .collect()
        });
        player
            .into_iter()
            .chain(guests)
            .chain(self.entity_handles().map(MoveWho::Entity))
    }

    /// What the push needs from one entity, or `None` when it is not pushed:
    /// removed, dead, a spectator, or (when `respect_piston_reaction` is true)
    /// ignores pistons. `pos` is the pushing block a body can stand on (none
    /// for a lid). Pistons and shulker boxes pass `true`; a shulker mob's lid
    /// uses its own exclusions (`lid_spares`) and passes `false`.
    fn push_body(
        &self,
        target: MoveWho,
        pos: Option<BlockPos>,
        steps: &StepHeights,
        respect_piston_reaction: bool,
    ) -> Option<Body> {
        match target {
            MoveWho::Player => {
                let p = self.player.as_ref()?;
                if p.spectator {
                    return None;
                }
                Some(Body {
                    bounds: p.bounds(),
                    position: p.position,
                    on_ground: p.ground.on_ground,
                    step_height: steps.player,
                    supported: pos.is_some() && p.ground.supporting_block == pos,
                })
            }
            MoveWho::Guest(conn) => {
                let host = self.lan.as_ref()?;
                let g = host.hub.guests.iter().find(|g| g.conn == conn)?;
                if g.dead || g.game_mode == 3 {
                    return None;
                }
                let p = g.position;
                Some(Body {
                    // `EntityDimensions.makeBoundingBox`: the width is halved as a float.
                    bounds: g.dimensions().bounds(Vec3::new(p[0], p[1], p[2])),
                    position: Vec3::new(p[0], p[1], p[2]),
                    on_ground: g.on_ground,
                    step_height: steps.guests.get(&conn).copied().unwrap_or(0.6),
                    supported: g
                        .motion
                        .as_ref()
                        .is_some_and(|m| pos.is_some() && m.ground.supporting_block == pos),
                })
            }
            MoveWho::Entity(handle) => {
                // A mob's `maxUpStep` reads its attribute map, which the
                // entity trait has no catalog for.
                let mob_step = match handle {
                    EntityHandle::Mob(i) => self
                        .mobs
                        .get(i)
                        .map(|m| m.max_up_step(&self.motion.attributes)),
                    _ => None,
                };
                with_entity!(self, handle, entity => {
                    if !entity.is_alive()
                        || (respect_piston_reaction
                            && entity.get_piston_push_reaction() == IgnoreEntity)
                    {
                        return None;
                    }
                    Some(Body {
                        bounds: Entity::bounds(entity),
                        position: entity.position(),
                        on_ground: entity.on_ground(),
                        step_height: mob_step.unwrap_or_else(|| entity.get_step_height()),
                        supported: pos.is_some_and(|pos| entity.is_supported_by(pos)),
                    })
                })
            }
        }
    }

    /// `Entity.move(MoverType.PISTON, movement)` for one pushed entity: the
    /// per-tick piston limit, then the block and world border collision scan.
    /// The move gate (arismoko/horizon#2414) is armed first, so a cancelled move spends none
    /// of the piston budget for this tick.
    fn move_pushed(
        &mut self,
        target: MoveWho,
        before: Aabb,
        at: [f64; 2],
        step_height: f32,
        on_ground: bool,
        movement: Vec3,
        piston_direction: Direction,
        pricked: &mut Vec<u32>,
    ) {
        let cause = MoverType::Piston;
        let mut gate = self.entity_move(target, cause, movement);
        if gate.skipped() {
            return;
        }
        let movement = gate.delta();
        if let MoveWho::Entity(EntityHandle::Mob(i)) = target
            && self.mobs[i].no_physics
        {
            let mob = &mut self.mobs[i];
            mob.horizontal_collision = false;
            mob.vertical_collision = false;
            mob.vertical_collision_below = false;
            if movement != Vec3::ZERO {
                self.apply_push(&mut gate, target, movement, Some(piston_direction));
            }
            let after = before.move_by(movement);
            self.piston_block_triggers(target, before, after);
            self.piston_cactus_contact(target, before, after, pricked);
            return;
        }
        let Some(limited) = self.limit_piston(target, movement) else {
            return;
        };
        // Only a locally simulated mob owns its fall and restitution.
        let mob = match target {
            MoveWho::Entity(EntityHandle::Mob(i)) if self.is_unoccupied_server_mob(i) => {
                Some((i, self.mobs[i].position))
            }
            _ => None,
        };
        // `limitPistonMovement` returns zero once the tick's budget is spent.
        if limited == Vec3::ZERO {
            // `Entity.move` stops there; `moveEntityByPiston` still applies
            // the block effects.
            if let Some((i, from)) = mob {
                self.finish_mob_move(i, limited, limited, Some(from));
            }
            if let MoveWho::Entity(EntityHandle::Tnt(i)) = target {
                let from = self.tnts[i].position;
                self.tnt_piston_block_effects(i, from);
            }
            if let MoveWho::Entity(EntityHandle::Falling(i)) = target {
                self.finish_falling_piston_move(i, before.min_position().y);
            }
            if let MoveWho::Entity(EntityHandle::Projectile(i)) = target {
                let at = self.creatures.projectiles[i].position;
                self.projectile_piston_block_effects(i, at);
            }
            self.piston_block_triggers(target, before, before);
            self.piston_cactus_contact(target, before, before, pricked);
            self.release_after_block_move(target, Some(piston_direction));
            return;
        }
        // `Entity.move`: a projectile a cobweb or powder snow holds stops dead
        // (`setDeltaMovement(Vec3.ZERO)`); a piston's push is not scaled.
        let projectile_from = match target {
            MoveWho::Entity(EntityHandle::Projectile(i)) => {
                self.creatures.projectiles.update(i, |p| {
                    if p.stuck_speed.length_squared() > 1.0e-7 {
                        p.stuck_speed = Vec3::ZERO;
                        p.velocity = Vec3::ZERO;
                    }
                    Some((i, p.position))
                })
            }
            _ => None,
        };
        // An armor stand: the same, through its own move's multiplier step.
        if let MoveWho::Entity(EntityHandle::ArmorStand(i)) = target {
            self.armor_stands[i].unstick(limited, MoverType::Piston);
        }
        // Primed TNT: a `PISTON` move uses up a pending stuck multiplier
        // without scaling the push, and powder snow reads its fall.
        let tnt = match target {
            MoveWho::Entity(EntityHandle::Tnt(i)) => {
                let t = &mut self.tnts[i];
                t.take_stuck();
                Some((
                    i,
                    t.position,
                    t.powder_snow_subject(&self.loop_context),
                    t.collision_context(),
                ))
            }
            _ => None,
        };
        let entities = self.pushed_entity_colliders(target);
        let resolved = with_piston_noclip(piston_direction, || {
            pushed_movement(
                &mut gate,
                SceneCollisions {
                    world: &self.world,
                    binding: self.collision,
                    subject: tnt.as_ref().map(|t| t.2),
                },
                self.border.geometry(),
                at,
                before,
                limited,
                step_height,
                on_ground,
                tnt.as_ref().map(|t| t.3),
                &entities,
            )
            .unwrap_or(Vec3::ZERO)
        });

        let tnt_from = tnt.map(|(i, from, ..)| (i, from));
        // Entity.move updates ground before its tiny-collision return.
        if let Some((i, _)) = mob
            && self.mobs[i].no_ai
        {
            self.mobs[i].on_ground = limited.y < 0.0 && limited.y != resolved.y;
        }
        // Only a locally simulated body uses its new landing surface for
        // restitution. Leave the client copy and occupied mob paths alone.
        let after_move =
            matches!(target, MoveWho::Entity(handle) if self.body_authority(handle) == Some(true));
        if mob.is_none() && !after_move {
            self.restitute_piston(target, limited, resolved);
        }
        let moved = resolved.length_squared() > 1.0e-7
            || limited.length_squared() - resolved.length_squared() < 1.0e-7;
        if moved {
            self.apply_push(&mut gate, target, resolved, Some(piston_direction));
        } else {
            // A move the collisions cut to nothing still ends in the check.
            self.release_after_block_move(target, Some(piston_direction));
        }
        with_piston_noclip(piston_direction, || {
            self.set_pushed_on_ground(target, limited, resolved);
        });
        // Restitution reads the new landing block even when the push was blocked.
        if let Some((i, from)) = mob {
            self.finish_mob_move(i, limited, resolved, Some(from));
        } else if after_move {
            self.restitute_piston(target, limited, resolved);
        }
        if let Some((i, from)) = tnt_from {
            self.finish_tnt_piston_move(i, from);
        }
        if let MoveWho::Entity(EntityHandle::Falling(i)) = target {
            self.finish_falling_piston_move(i, before.min_position().y);
        }
        if let Some((i, from)) = projectile_from {
            self.projectile_piston_block_effects(i, from);
        }
        let after = if moved {
            before.move_by(resolved)
        } else {
            before
        };
        self.piston_block_triggers(target, before, after);
        self.piston_cactus_contact(target, before, after, pricked);
    }

    /// A mod's direct move only needs restitution here. Its own path
    /// already accounted for the blocks crossed during the move.
    fn restitute_mob_move(&mut self, i: usize, limited: Vec3, resolved: Vec3) {
        self.finish_mob_move(i, limited, resolved, None);
    }

    /// After restitution, `PistonMovingBlockEntity.moveEntityByPiston` calls
    /// `applyEffectsFromBlocks(previousPos, position)` even for a stopped push.
    fn finish_mob_move(
        &mut self,
        i: usize,
        limited: Vec3,
        resolved: Vec3,
        piston_from: Option<Vec3>,
    ) {
        let mut events = Vec::new();
        let mut mobs = self.mobs.lift();
        let mut lent = horizon_client::health::LentLevel::take(&mut self.world);
        // Restitution may call a block Part. Return both loans, including
        // their progressed state, before propagating a callback panic.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let world = self.mob_world_base(&[]);
            let mut level = horizon_client::health::DamageLevel::lent(
                &self.world,
                &self.pack.assets.registry,
                &mut lent,
                Some(world_items!(self)),
                Some(&self.pack.block_registries),
                &self.damage_hooks,
            )
            .with_attributes(&self.motion.attributes)
            .with_epoch(self.native_lifecycle.epoch())
            .with_entity_attachments(&self.entity_attachments);
            let mob = &mut mobs[i];
            mob.restitute_movement(&world, &mut level, limited, resolved);
            if let Some(from) = piston_from {
                let ground = if limited == Vec3::ZERO {
                    mob.on_ground
                } else {
                    mob.vertical_collision_below
                };
                mob.piston_moved_fall(&world, &mut level, from, ground, &mut events);
            }
        }));
        lent.give_back(&mut self.world);
        self.mobs
            .restore(mobs, horizon_client::join_seq::RestoreOrder::SurvivorsFirst);
        if let Err(payload) = result {
            std::panic::resume_unwind(payload);
        }
        if !events.is_empty()
            && let Err(e) = self.handle_mob_events(events)
        {
            log::warn!("Horizon: piston landing: {e}");
        }
    }

    /// `Entity.restituteMovementAfterCollisions` after a displacement, for a
    /// server entity (`canSimulateMovement`; a player's own client moves it):
    /// an axis the collision cut off stops (no entity bounces off walls), and
    /// a cut-off vertical push stops the fall or rise, except a fall onto
    /// slime fast enough to bounce. The bounce is of the entity's own
    /// velocity, scaled by the part of the push that was made. The ground
    /// flag is set by `set_pushed_on_ground`.
    fn restitute_piston(&mut self, target: MoveWho, limited: Vec3, resolved: Vec3) {
        let MoveWho::Entity(handle) = target else {
            return;
        };
        // `Mth.equal` horizontally, exact vertically, as `Entity.move` compares.
        let collided_x = (limited.x - resolved.x).abs() >= 1.0e-5;
        let collided_z = (limited.z - resolved.z).abs() >= 1.0e-5;
        let moved_vertically = limited.y.abs() > 0.0;
        let vertical = limited.y != resolved.y;
        if !(collided_x || collided_z || moved_vertically && vertical) {
            return;
        }
        let below = vertical && limited.y < 0.0;
        let blocks = world_movement!(self);
        with_entity_mut!(self, handle, entity => {
            let slime = below && {
                let p = crate::motion::legacy_block_support_at(
                    &self.world, blocks, entity.position(), entity.move_support(),
                );
                &*self.res.facts().get(self.world.block(p.x, p.y, p.z)).name == "minecraft:slime_block"
            };
            let velocity = entity.velocity_mut();
            if collided_x {
                velocity.x = 0.0;
            }
            if collided_z {
                velocity.z = 0.0;
            }
            if vertical {
                velocity.y = crate::entities::vertical_collision_velocity(
                    velocity.y, resolved.y, 0.04, below, slime,
                );
            }
        });
    }

    /// `Entity.move`: which copy updates support on a horizontal push.
    /// Boats follow their driver; living entities have separate simulation rules.
    fn body_authority(&self, handle: EntityHandle) -> Option<bool> {
        match handle {
            EntityHandle::Boat(i) => Some(self.boat_can_simulate_movement(self.boats[i].id)),
            EntityHandle::Item(_)
            | EntityHandle::Orb(_)
            | EntityHandle::Cart(_)
            | EntityHandle::Projectile(_)
            | EntityHandle::Rocket(_)
            | EntityHandle::Tnt(_)
            | EntityHandle::Falling(_)
            | EntityHandle::Trident(_) => {
                Some(!self.options.execution_role.is_client() && self.remote.is_none())
            }
            _ => None,
        }
    }

    fn is_unoccupied_server_mob(&self, i: usize) -> bool {
        let m = &self.mobs[i];
        !self.options.execution_role.is_client()
            && self.remote.is_none()
            && !m.extra.passenger
            && m.extra.mount.is_none()
            && m.rider.is_none()
            && m.extra.rider.is_none()
            && self.riding != Some(m.id)
            && self.lan.as_ref().is_none_or(|host| {
                !host
                    .hub
                    .guests
                    .iter()
                    .any(|g| host.hub.here(g) && g.vehicle == Some(m.id))
            })
    }

    /// The end of a block's `Entity.move` push: updates collision flags
    /// (`horizontalCollision`, `verticalCollision`, `verticalCollisionBelow`)
    /// and ground support (`Entity.setOnGroundWithMovement`).
    fn set_pushed_on_ground(&mut self, target: MoveWho, wanted: Vec3, moved: Vec3) {
        let horizontal = horizon_world::entity_move::horizontal_axis_blocked(wanted.x, moved.x)
            || horizon_world::entity_move::horizontal_axis_blocked(wanted.z, moved.z);
        let vertical = wanted.y != moved.y;
        let below = vertical && wanted.y < 0.0;
        match target {
            MoveWho::Player => {
                let (world, collision) = (&self.world, self.collision);
                if let Some(p) = self.player.as_mut() {
                    p.collision.horizontal = horizontal;
                    if wanted.y.abs() > 0.0 || !p.server_copy {
                        p.collision.vertical = vertical;
                        p.collision.below = below;
                        let pos = p.position;
                        let bounds = p.bounds();
                        let mut scene = SceneCollisions {
                            world,
                            binding: collision,
                            subject: Some(p.powder_snow_subject()),
                        };
                        let _ = p.ground.set_with_movement(
                            below,
                            horizontal,
                            bounds,
                            Some(moved),
                            |feet| {
                                horizon_world::ground_support::find_supporting_block(
                                    &mut scene,
                                    CollisionContext::position(pos.y)
                                        .with_descending(p.shift_key_down)
                                        .with_entity_kind(
                                            horizon_world::collision_context::EntityContextKind::Player,
                                        ),
                                    pos,
                                    feet,
                                    1_000_000,
                                )
                            },
                        );
                    }
                }
            }
            MoveWho::Guest(conn) => {
                let (world, collision) = (&self.world, self.collision);
                let Some(host) = self.lan.as_mut() else {
                    return;
                };
                let vertical_update = (wanted.y.abs() > 0.0).then_some((vertical, below));
                host.hub.update_guest(conn, |g| {
                    g.horizontal_collision = horizontal;
                    if let Some((vertical, below)) = vertical_update {
                        g.vertical_collision = vertical;
                        g.vertical_collision_below = below;
                        g.on_ground = below;
                        g.rests_on_ground = below;
                    }
                    let descending = g.sneaking;
                    let exclusions = g.collision_exclusions.boxes();
                    if let Some(m) = g.motion.as_deref_mut() {
                        m.collision.horizontal = horizontal;
                        if let Some((vertical, below)) = vertical_update {
                            m.collision.vertical = vertical;
                            m.collision.below = below;
                            let pos = m.position;
                            let bounds = m.bounds();
                            let mut scene = SceneCollisions {
                                world,
                                binding: collision,
                                subject: Some(m.powder_snow_subject()),
                            };
                            let mut collisions = horizon_world::collision_exclusions::Excluding {
                                world: &mut scene,
                                boxes: exclusions,
                            };
                            let _ = m.ground.set_with_movement(
                                below,
                                horizontal,
                                bounds,
                                Some(moved),
                                |feet| {
                                    horizon_world::ground_support::find_supporting_block(
                                        &mut collisions,
                                        CollisionContext::position(pos.y)
                                            .with_descending(descending)
                                            .with_entity_kind(
                                                horizon_world::collision_context::EntityContextKind::Player,
                                            ),
                                        pos,
                                        feet,
                                        1_000_000,
                                    )
                                },
                            );
                        }
                    }
                });
            }
            MoveWho::Entity(handle) => {
                if let EntityHandle::Mob(i) = handle {
                    let authoritative =
                        !self.options.execution_role.is_client() && self.remote.is_none();
                    let mob = &mut self.mobs[i];
                    mob.horizontal_collision = horizontal;
                    if wanted.y.abs() > 0.0 || authoritative {
                        mob.vertical_collision = vertical;
                        mob.vertical_collision_below = below;
                    }
                }
                // Entity.move: a non-authoritative copy updates the flag only
                // on a vertical request, not on a horizontal or zero move.
                if wanted.y == 0.0 && self.body_authority(handle) == Some(false) {
                    return;
                }
                let on_ground = below;
                let mut scene = SceneCollisions {
                    world: &self.world,
                    binding: self.collision,
                    subject: match handle {
                        EntityHandle::Tnt(i) => {
                            Some(self.tnts[i].powder_snow_subject(&self.loop_context))
                        }
                        _ => None,
                    },
                };
                with_entity_mut!(self, handle, entity => {
                    entity.set_piston_on_ground(on_ground);
                    entity.refresh_move_support(&mut scene, Some(moved));
                });
            }
        }
    }

    /// `Entity.limitPistonMovement`: each axis may travel at most 0.51 blocks
    /// per game tick, and a move touches only its first non-zero axis.
    pub(super) fn limit_piston(&mut self, target: MoveWho, movement: Vec3) -> Option<Vec3> {
        use horizon_client::join_seq::Joined as _;
        let time = self.world.game_time;
        let limit = |state: &mut PistonMovement| state.limit(movement, || Ok::<i64, ()>(time)).ok();
        let body = match target {
            MoveWho::Player => return limit(&mut self.player.as_mut()?.piston),
            MoveWho::Guest(conn) => {
                if let Some(motion) = self.lan.as_mut()?.hub.guests.motion_mut(conn) {
                    return limit(&mut motion.piston);
                }
                PistonBody::Guest(conn)
            }
            MoveWho::Entity(EntityHandle::Mob(i)) => return limit(&mut self.mobs[i].piston),
            MoveWho::Entity(h) => PistonBody::Listed(with_entity!(self, h, e => e.join_seq())),
        };
        let deltas = &mut self.persist.piston_deltas;
        if deltas.tick != time {
            deltas.tick = time;
            deltas.moves.clear();
        }
        limit(deltas.moves.entry(body).or_default())
    }

    fn apply_push(
        &mut self,
        gate: &mut MoveGate,
        target: MoveWho,
        movement: Vec3,
        piston_direction: Option<Direction>,
    ) {
        if gate.skipped() {
            return;
        }
        let id = match target {
            MoveWho::Player => {
                if let Some(p) = self.player.as_mut() {
                    p.position = p.position.add_vector(movement);
                }
                u32::try_from(self.own_entity_id()).ok()
            }
            MoveWho::Guest(conn) => self.lan.as_mut().and_then(|host| {
                host.hub.update_guest(conn, |g| {
                    // The body and the hub's copy of its position move together:
                    // `leave_guest` writes the body back over the hub's.
                    for (slot, delta) in g.position.iter_mut().zip(movement.components()) {
                        *slot += delta;
                    }
                    if let Some(m) = g.motion.as_deref_mut() {
                        m.position = m.position.add_vector(movement);
                    }
                    g.entity_id as u32
                })
            }),
            MoveWho::Entity(handle) => {
                let id = with_entity_mut!(self, handle, entity => {
                    entity.move_entity(gate, movement);
                    entity.id()
                });
                self.release_after_block_move(target, piston_direction);
                Some(id)
            }
        };
        // `Entity.move` by the piston is one `setPos`.
        if let Some(id) = id {
            self.entity_section_moved_id(id);
            self.tell_entity_sections();
        }
    }

    /// `AbstractArrow.move` with a mover other than the arrow itself (a
    /// piston, a shulker lid): after `Entity.move`, whether or not it went
    /// anywhere, a stuck arrow or trident with nothing to collide with within
    /// 0.06 starts falling (`shouldFall`, `startFalling`). Its own tick only
    /// checks once the block at its position changes, a tick later.
    fn release_after_block_move(&mut self, target: MoveWho, piston_direction: Option<Direction>) {
        let MoveWho::Entity(handle) = target else {
            return;
        };
        let Some(bounds) = with_entity!(self, handle, entity => entity.piston_release_bounds())
        else {
            return;
        };
        let no_block_collision = {
            let mut scene = SceneCollisions {
                world: &self.world,
                binding: self.collision,
                subject: None,
            };
            // AbstractArrow.move calls shouldFall before moveEntityByPiston
            // clears NOCLIP, even when the push was limited to zero.
            let mut clear = || no_collision_empty(&mut scene, bounds);
            match piston_direction {
                Some(direction) => with_piston_noclip(direction, clear),
                None => clear(),
            }
        };
        with_entity_mut!(self, handle, entity => {
            entity.release_after_piston(no_block_collision)
        });
    }

    /// `causeBounce`: a slime block sets the velocity along the movement axis.
    fn bounce(&mut self, target: MoveWho, movement: Direction) {
        match target {
            MoveWho::Player => {
                if let Some(p) = self.player.as_mut() {
                    p.velocity = piston_push::bounce_velocity(movement, p.velocity);
                }
            }
            MoveWho::Guest(conn) => {
                if let Some(host) = self.lan.as_mut()
                    && let Some(motion) = host.hub.guests.motion_mut(conn)
                {
                    motion.velocity = piston_push::bounce_velocity(movement, motion.velocity);
                }
            }
            MoveWho::Entity(handle) => {
                with_entity_mut!(self, handle, entity => Entity::piston_slime_bounce(entity, movement))
            }
        }
    }
}

/// Broad phase for both the moving face and the honey passenger box.
fn piston_reach(pos: BlockPos) -> Aabb {
    let low = Vec3::from_block(pos);
    Aabb::new(
        low.add_vector(Vec3::new(-2.0, -2.0, -2.0)),
        low.add_vector(Vec3::new(3.0, 3.0, 3.0)),
    )
}

/// The lid's push: the swept box in world space (`Shulker.
/// getProgressDeltaAabb`) and the movement out along the facing, the box's own
/// size plus 0.01 (`ShulkerBoxBlockEntity.moveCollidedEntities`).
fn shulker_lid(facing: u8, lid: [f64; 6]) -> (Vec3, Aabb) {
    let direction = Direction::ALL[usize::from(facing) % Direction::ALL.len()];
    let [x, y, z] = direction.normal();
    (
        Vec3::new(
            (lid[3] - lid[0] + 0.01) * f64::from(x),
            (lid[4] - lid[1] + 0.01) * f64::from(y),
            (lid[5] - lid[2] + 0.01) * f64::from(z),
        ),
        Aabb::new(
            Vec3::new(lid[0], lid[1], lid[2]),
            Vec3::new(lid[3], lid[4], lid[5]),
        ),
    )
}

/// The lid of the box at `pos` moved from `before` to `after` in this tick: a guest's client moves
/// its own, and pushes itself by it, once it hears of it.
pub(in crate::game) fn note_lid(
    hub: &mut horizon_client::lan::hub::Hub,
    pos: [i32; 3],
    facing: u8,
    before: Shulker,
    after: &Shulker,
    push: Option<[f64; 6]>,
) {
    use horizon_client::lan::lids::{Push, at_rest};
    let push = push.map(|lid| {
        let (step, area) = shulker_lid(facing, lid);
        Push { area, step }
    });
    let way = Direction::ALL[usize::from(facing) % Direction::ALL.len()].normal();
    let lids = (at_rest(before), after);
    hub.lids
        .moved(&hub.config.dimension, (pos, way), lids, push, hub.ticks);
}

/// `Entity.move(MoverType.PISTON, movement)` for a pushed body: the movement
/// it makes. The world's blocks stop it, and so does the world border:
/// `Entity.collectCollidersIgnoringWorldBorder` adds the border's walls when
/// the body is inside close to the border, as ordinary movement does. The
/// `gate` is the push's armed move gate (arismoko/horizon#2414); the resolve goes through it.
fn pushed_movement<W>(
    gate: &mut MoveGate,
    blocks: W,
    border: &BorderGeometry,
    at: [f64; 2],
    before: Aabb,
    movement: Vec3,
    step_height: f32,
    on_ground: bool,
    context: Option<CollisionContext<'_>>,
    entities: &[Aabb],
) -> horizon_client::Result<Vec3>
where
    W: BlockCollisionWorld<Error = std::io::Error> + EntityMovementWorld<Error = std::io::Error>,
{
    // Without the entity's own context, the one `resolve` reads at its feet.
    let context = context.unwrap_or_else(|| CollisionContext::position(before.min_position().y));
    let mut collisions = EntityCollisions::with_border(blocks, border, at);
    collisions.entities = entities;
    horizon_client::move_gate::entities_resolve_with_context(
        gate,
        &mut collisions,
        before,
        movement,
        step_height,
        on_ground,
        context,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_client::collisions::EmptyCollisions;

    /// A border 10 wide around the origin: its wall's inner face is at x = 5.
    fn border() -> BorderGeometry {
        BorderGeometry::new([0.0, 0.0], 10.0, 29_999_984).expect("a border")
    }

    /// `Entity.collectCollidersIgnoringWorldBorder`: the border's walls stop a
    /// pushed body that is inside close to the border.
    #[test]
    fn a_pushed_body_stops_at_the_world_border() {
        // A body 0.6 wide, 0.4 blocks short of the wall, pushed east into it.
        let before = Aabb::new(Vec3::new(4.0, 0.0, 0.0), Vec3::new(4.6, 1.8, 0.6));
        let border = border();
        let moved = pushed_movement(
            &mut MoveGate::new(),
            EmptyCollisions,
            &border,
            [4.3, 0.3],
            before,
            Vec3::new(0.51, 0.0, 0.0),
            0.0,
            false,
            None,
            &[],
        )
        .expect("the push resolves");
        // The wall stops the body 0.4 blocks short of the whole push.
        assert!(
            (moved.x - 0.4).abs() < 1.0e-9,
            "the body was not stopped by the border: {moved:?}"
        );
    }

    /// Away from the border, the same push moves the whole way.
    #[test]
    fn a_pushed_body_moves_whole_away_from_the_border() {
        let before = Aabb::new(Vec3::new(0.0, 0.0, 0.0), Vec3::new(0.6, 1.8, 0.6));
        let border = border();
        let moved = pushed_movement(
            &mut MoveGate::new(),
            EmptyCollisions,
            &border,
            [0.3, 0.3],
            before,
            Vec3::new(0.51, 0.0, 0.0),
            0.0,
            false,
            None,
            &[],
        )
        .expect("the push resolves");
        assert!(
            (moved.x - 0.51).abs() < 1.0e-9,
            "the body did not move the whole push: {moved:?}"
        );
    }
}

#[cfg(test)]
mod order_tests {
    use crate::game::{Audio, Game, Options, Progress, Settings, load_resources};
    use horizon_client::chunk::Chunk;
    use horizon_core::geometry::Vec3;
    use horizon_core::{geometry::Direction, position::BlockPos};
    use horizon_world::level::pistons::MovingPiston;
    use std::sync::Arc;

    fn order_game<'a>(
        resources: &'a mut Option<Arc<crate::game::Resources>>,
        case: &str,
    ) -> Game<'a> {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let settings = Settings::default();
        let loaded = load_resources(
            horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            std::time::Instant::now(),
            false,
            crate::game::execution_role::ExecutionRole::IntegratedServer,
            &Progress::new(),
            &mut |_, _| unreachable!(),
        )
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.game_dir = Some(
            std::env::temp_dir().join(format!("horizon-piston-{case}-unit-{}", std::process::id())),
        );
        options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
        let mut game = Game::new(
            resources.insert(loaded.resources),
            loaded.pack,
            loaded.gui.unwrap(),
            options,
            settings,
            Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
                root,
            )),
            None,
        )
        .unwrap();
        game.build_registries();
        game.set_allow_commands(true);
        game
    }

    /// A stone pushes a primed TNT east, into the cell a second stone is
    /// sliding north out of (half way there). The TNT collides with that
    /// stone at its progress when the push happens
    /// (`PistonMovingBlockEntity.getCollisionShape`): gone already when it
    /// ticked first, still in the way when it ticks second (#11399). A block
    /// moving the push's own way would not collide at all (`NOCLIP`).
    #[test]
    #[ignore = "daily"]
    fn a_pushed_entity_meets_the_other_moving_blocks_as_they_are_at_its_push() {
        let mut resources = None;
        let mut game = order_game(&mut resources, "order");
        let registry = &game.pack.assets.registry;
        let stone = registry.default_state("minecraft:stone").unwrap();
        let moving = registry.default_state("minecraft:moving_piston").unwrap();
        let mut chunk = Chunk::empty(0, 0);
        for x in 0..16 {
            for z in 0..16 {
                chunk.set(x, 199, z, stone.0);
            }
        }
        chunk.set(5, 200, 5, moving.0);
        chunk.set(6, 200, 4, moving.0);
        game.world.chunks.insert((0, 0), Arc::new(chunk));
        let piston = |id, direction, progress| MovingPiston {
            moved_state: stone,
            direction,
            extending: true,
            source: false,
            progress,
            progress_o: progress,
            last_ticked: 0,
            death_ticks: 0,
            id,
        };
        let mut moved = Vec::new();
        for far_first in [true, false] {
            // The near stone moves east from x 4; the far one north from z 5,
            // half way: its box covers z 4.5 to 5.5, then z 4 to 5.
            let near = (BlockPos::new(5, 200, 5), piston(1, Direction::East, 0.0));
            let far = (BlockPos::new(6, 200, 4), piston(2, Direction::North, 0.5));
            game.block_ticks.moving_pistons = if far_first {
                vec![far, near]
            } else {
                vec![near, far]
            };
            game.sync_moving_pistons();
            game.tnts.clear();
            assert!(game.run_command("summon tnt 5.5 200 5.5 {fuse:80,Motion:[0.0d,0.0d,0.0d]}"));
            let before = game.tnts[0].position.x;
            // PistonMovingBlockEntity.tick of each, in order: half a block on.
            let pushes: Vec<_> = game
                .block_ticks
                .moving_pistons
                .iter()
                .map(|&(pos, old)| (pos, old, old.progress + 0.5))
                .collect();
            for (_, piston) in &mut game.block_ticks.moving_pistons {
                piston.progress += 0.5;
            }
            game.push_piston_entities(pushes);
            moved.push(game.tnts[0].position.x - before);
        }
        // The near stone's box reaches the TNT's centre at x 5.5: half its
        // vanilla EntityTypes.TNT width (0.98F, widened to double) plus
        // PUSH_OFFSET. The far stone's old box stops it at x 6.
        let expected = f64::from(0.98_f32) * 0.5 + 0.01;
        assert!(
            (moved[0] - expected).abs() < 1e-9,
            "far stone gone first: {}",
            moved[0]
        );
        assert!(moved[1] < 0.02, "far stone still in the way: {}", moved[1]);
    }

    /// A cancelled push spends none of the piston budget (arismoko/horizon#2414, design
    /// arismoko/horizon#2308: the hook fires before `limit_piston`). A listener cancels the
    /// first push of a tick - the TNT does not move - and then lets the
    /// second push of the same tick through: it still travels the whole
    /// per-tick budget, which a spent one would have clamped to almost
    /// nothing.
    #[test]
    #[ignore = "daily"]
    fn a_cancelled_push_spends_none_of_the_piston_budget() {
        use mod_api::{EntityMoveEvent, Flow, Hooks, LoopContext};
        struct Gate(std::sync::Arc<std::sync::atomic::AtomicBool>);
        #[mod_api::__subscriptions]
        impl Hooks for Gate {
            fn entity_move(&self, _: &dyn LoopContext, _: &mut EntityMoveEvent<'_>) -> Flow {
                if self.0.load(std::sync::atomic::Ordering::Relaxed) {
                    Flow::Cancel
                } else {
                    Flow::Continue
                }
            }
        }
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "cancel_gate",
            Box::new(Gate(cancel.clone())),
        )]
        .into();
        let mut resources = None;
        let mut game = order_game(&mut resources, "budget");
        let registry = &game.pack.assets.registry;
        let stone = registry.default_state("minecraft:stone").unwrap();
        let moving = registry.default_state("minecraft:moving_piston").unwrap();
        let mut chunk = Chunk::empty(0, 0);
        for x in 0..16 {
            for z in 0..16 {
                chunk.set(x, 199, z, stone.0);
            }
        }
        chunk.set(5, 200, 5, moving.0);
        game.world.chunks.insert((0, 0), Arc::new(chunk));
        let piston = |id, direction, progress| MovingPiston {
            moved_state: stone,
            direction,
            extending: true,
            source: false,
            progress,
            progress_o: progress,
            last_ticked: 0,
            death_ticks: 0,
            id,
        };
        mod_platform::testing::with_mods(mods, || {
            let mut travelled = Vec::new();
            for cancelled in [true, false] {
                cancel.store(cancelled, std::sync::atomic::Ordering::Relaxed);
                game.block_ticks.moving_pistons =
                    vec![(BlockPos::new(5, 200, 5), piston(1, Direction::East, 0.0))];
                game.sync_moving_pistons();
                game.tnts.clear();
                assert!(
                    game.run_command("summon tnt 5.5 200 5.5 {fuse:80,Motion:[0.0d,0.0d,0.0d]}")
                );
                let before = game.tnts[0].position.x;
                let pushes: Vec<_> = game
                    .block_ticks
                    .moving_pistons
                    .iter()
                    .map(|&(pos, old)| (pos, old, old.progress + 0.5))
                    .collect();
                for (_, piston) in &mut game.block_ticks.moving_pistons {
                    piston.progress += 0.5;
                }
                game.push_piston_entities(pushes);
                travelled.push(game.tnts[0].position.x - before);
            }
            assert!(
                travelled[0].abs() < 1e-9,
                "the cancelled push moved the TNT: {}",
                travelled[0]
            );
            assert!(
                travelled[1] > 0.4,
                "the second push of the same tick lost the budget: {}",
                travelled[1]
            );
        });
    }

    /// A primed TNT pushed east by a piston into a stone wall loses its
    /// horizontal velocity, matching `Entity.move(MoverType.PISTON, …)`
    /// restitution even in a chunk that does not tick entities (#12022).
    #[test]
    #[ignore = "daily"]
    fn a_pushed_tnt_loses_velocity_into_a_wall() {
        let mut resources = None;
        let mut game = order_game(&mut resources, "velocity");
        let registry = &game.pack.assets.registry;
        let stone = registry.default_state("minecraft:stone").unwrap();
        let moving = registry.default_state("minecraft:moving_piston").unwrap();
        let mut chunk = Chunk::empty(0, 0);
        for x in 0..16 {
            for z in 0..16 {
                chunk.set(x, 199, z, stone.0);
            }
        }
        // Stone wall at x=6 blocks the TNT pushed east by the piston at x=5.
        chunk.set(6, 200, 5, stone.0);
        chunk.set(5, 200, 5, moving.0);
        game.world.chunks.insert((0, 0), Arc::new(chunk));
        let piston = MovingPiston {
            moved_state: stone,
            direction: Direction::East,
            extending: true,
            source: false,
            progress: 0.0,
            progress_o: 0.0,
            last_ticked: 0,
            death_ticks: 0,
            id: 1,
        };
        game.block_ticks.moving_pistons = vec![(BlockPos::new(5, 200, 5), piston)];
        game.sync_moving_pistons();
        game.tnts.clear();
        assert!(game.run_command("summon tnt 5.5 200 5.5 {fuse:80,Motion:[0.4d,0.0d,0.0d]}"));
        assert!(
            (game.tnts[0].velocity.x - 0.4).abs() < 1.0e-9,
            "TNT starts with vx 0.4, got {:?}",
            game.tnts[0].velocity
        );
        // Piston advances from progress 0 to 0.5 and pushes the TNT east.
        let pushes: Vec<_> = game
            .block_ticks
            .moving_pistons
            .iter()
            .map(|&(pos, old)| (pos, old, old.progress + 0.5))
            .collect();
        for (_, piston) in &mut game.block_ticks.moving_pistons {
            piston.progress += 0.5;
        }
        game.push_piston_entities(pushes);
        // The stone wall at x=6 stops the TNT; its horizontal velocity must be zeroed.
        assert!(
            game.tnts[0].velocity.x.abs() < 1.0e-9,
            "TNT velocity.x should be zeroed by the wall, got {:?}",
            game.tnts[0].velocity
        );
    }

    /// A primed TNT pushed down by a piston onto a slime block bounces up,
    /// matching vanilla's restitution even in a lazy chunk (#12022).
    #[test]
    #[ignore = "daily"]
    fn a_pushed_tnt_bounces_on_slime() {
        let mut resources = None;
        let mut game = order_game(&mut resources, "slime");
        let registry = &game.pack.assets.registry;
        let stone = registry.default_state("minecraft:stone").unwrap();
        let slime = registry.default_state("minecraft:slime_block").unwrap();
        let moving = registry.default_state("minecraft:moving_piston").unwrap();
        let mut chunk = Chunk::empty(0, 0);
        for x in 0..16 {
            for z in 0..16 {
                chunk.set(x, 199, z, stone.0);
            }
        }
        // Slime block at y=199 under the TNT pushed down by the piston at y=200.
        chunk.set(5, 199, 5, slime.0);
        chunk.set(5, 200, 5, moving.0);
        game.world.chunks.insert((0, 0), Arc::new(chunk));
        let piston = MovingPiston {
            moved_state: stone,
            direction: Direction::Down,
            extending: true,
            source: false,
            progress: 0.0,
            progress_o: 0.0,
            last_ticked: 0,
            death_ticks: 0,
            id: 1,
        };
        // Pinned 26.3 PistonMovingBlockEntity.moveCollidedEntities, without entity ticks.
        for (floor, y, vy, final_y, final_vy) in [
            (slime, 200.5, -0.4, 200.0, 0.3510000138133766_f64),
            (stone, 200.5, -0.4, 200.0, 0.0),
            (slime, 200.0, -0.4, 200.0, 0.3200000047683716),
            (slime, 200.00001, -0.4, 200.00001, 0.32000064476813395),
            (slime, 200.5, 0.3, 200.0, 0.0),
        ] {
            game.world.set(5, 199, 5, floor).unwrap();
            game.block_ticks.moving_pistons = vec![(BlockPos::new(5, 200, 5), piston)];
            game.sync_moving_pistons();
            game.tnts.clear();
            assert!(game.run_command(&format!(
                "summon tnt 5.5 {y} 5.5 {{fuse:80,Motion:[0.0d,{vy}d,0.0d]}}"
            )));
            assert_eq!(game.tnts[0].velocity.y, vy);
            let pushes: Vec<_> = game
                .block_ticks
                .moving_pistons
                .iter()
                .map(|&(pos, old)| (pos, old, old.progress + 0.5))
                .collect();
            for (_, piston) in &mut game.block_ticks.moving_pistons {
                piston.progress += 0.5;
            }
            game.push_piston_entities(pushes);
            assert_eq!(game.tnts[0].position, Vec3::new(5.5, final_y, 5.5));
            assert_eq!(game.tnts[0].velocity.y.to_bits(), final_vy.to_bits());
            assert!(game.tnts[0].on_ground);
        }
    }

    /// A continuous geyser and a moving piston pushing the same primed TNT
    /// out of a cobweb (#14624): vanilla ticks both from
    /// `Level.blockEntityTickers` in the order they joined it. The geyser
    /// here joined at its placement, before the piston started, so its 0.2
    /// lands first and the piston's push wipes the TNT's motion out (a
    /// pending cobweb stuck multiplier: `Entity.move` starts a stuck entity
    /// from rest); with no piston the 0.2 stands. A geyser placed after the
    /// piston started joined after it, so its 0.2 stands after the push.
    #[test]
    #[ignore = "daily"]
    fn a_geysers_push_is_wiped_by_a_piston_that_joined_after_it() {
        super::h255_mob_piston_ground_tests::with_game(|game| {
            for cmd in [
                "setblock 5 199 5 minecraft:lava",
                "setblock 5 200 5 minecraft:potent_sulfur[potent_sulfur_state=continuous]",
                "setblock 5 201 5 minecraft:water",
                "setblock 5 202 5 minecraft:cobweb",
                "summon tnt 6.2 202 5.5 {fuse:200,Motion:[0.0d,0.0d,0.0d]}",
            ] {
                assert!(game.run_command(cmd), "{cmd}");
            }
            assert!(
                game.world
                    .block_entities
                    .listed(horizon_client::block_entities::Listed::PotentSulfur)
                    .next()
                    .is_some(),
                "the geyser has a block entity"
            );
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            let start = Vec3::new(6.2, 202.0, 5.5);
            let reset_tnt = |game: &mut Game<'_>| {
                game.tnts[0].position = start;
                game.tnts[0].velocity = Vec3::ZERO;
                // The stuck multiplier its cobweb contact leaves for the
                // next move, as the tick's entity pass before these left it.
                game.tnts[0].stuck = horizon_client::falling_block::web_multiplier();
            };
            let tick_both = |game: &mut Game<'_>| {
                game.world.game_time += 1;
                game.tick_moving_pistons().unwrap();
                game.tick_block_entities().unwrap();
            };

            // Control: no piston, the geyser's 0.2 stands.
            reset_tnt(game);
            tick_both(game);
            assert_eq!(
                game.tnts[0].velocity.y,
                f64::from(0.2f32),
                "control: the geyser launches the TNT"
            );
            assert_eq!(game.tnts[0].position, start);

            // The geyser joined first: a piston starting after it pushes
            // after it, and the push wipes the 0.2 out.
            assert!(game.run_command("setblock 6 202 5 minecraft:moving_piston"));
            let piston = MovingPiston {
                moved_state: stone,
                direction: Direction::West,
                extending: true,
                source: false,
                progress: 0.0,
                progress_o: 0.0,
                last_ticked: 0,
                death_ticks: 0,
                id: 0,
            };
            game.block_ticks
                .load_moving_piston(BlockPos::new(6, 202, 5), piston);
            game.sync_moving_pistons();
            reset_tnt(game);
            tick_both(game);
            assert!(
                game.tnts[0].position.x < start.x - 0.05,
                "the piston pushed the TNT: {:?}",
                game.tnts[0].position
            );
            assert_eq!(
                game.tnts[0].velocity.y, 0.0,
                "the piston push after the geyser wipes its 0.2 out"
            );

            // A geyser placed after the piston started joined after it: the
            // piston pushes first, then the geyser's 0.2 stands.
            assert!(game.run_command("setblock 5 200 5 minecraft:air"));
            game.block_ticks
                .load_moving_piston(BlockPos::new(6, 202, 5), piston);
            game.sync_moving_pistons();
            assert!(game.run_command(
                "setblock 5 200 5 minecraft:potent_sulfur[potent_sulfur_state=continuous]"
            ));
            reset_tnt(game);
            tick_both(game);
            assert!(
                game.tnts[0].position.x < start.x - 0.05,
                "the piston pushed the TNT: {:?}",
                game.tnts[0].position
            );
            assert_eq!(
                game.tnts[0].velocity.y,
                f64::from(0.2f32),
                "a geyser that joined after the piston launches after its push"
            );
        });
    }
}

#[cfg(test)]
mod h255_mob_piston_ground_tests {
    use super::*;
    use crate::game::{Audio, Options, Progress, Settings, load_resources};
    use horizon_client::{chunk::Chunk, motion::PlayerMotion};
    use horizon_core::{position::ChunkPos, random::RandomSource};
    use std::sync::Arc;
    pub(super) fn with_game(test: impl FnOnce(&mut Game<'_>)) {
        with_role_game(
            crate::game::execution_role::ExecutionRole::IntegratedServer,
            test,
        );
    }
    fn with_role_game(
        role: crate::game::execution_role::ExecutionRole,
        test: impl FnOnce(&mut Game<'_>),
    ) {
        mod_platform::testing::with_mods(Default::default(), || {
            let root =
                std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
            let settings = Settings::default();
            let loaded = load_resources(
                horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
                Vec::new(),
                None,
                &root,
                &settings,
                std::time::Instant::now(),
                false,
                crate::game::execution_role::ExecutionRole::IntegratedServer,
                &Progress::new(),
                &mut |_, _| unreachable!(),
            )
            .unwrap();
            let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
            options.resources = root.clone();
            options.game_dir = Some(
                std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap())
                    .join(format!("h255-{:?}", std::thread::current().id())),
            );
            options.execution_role = role;
            let mut game = Game::new(
                &loaded.resources,
                loaded.pack,
                loaded.gui.unwrap(),
                options,
                settings,
                Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
                    root.clone(),
                )),
                None,
            )
            .unwrap();
            game.native_lifecycle
                .begin_open(mod_api::Authority::IntegratedServer);
            game.build_registries();
            game.set_allow_commands(true);

            let mut center = Chunk::empty(0, 0);
            center.lit = true;
            game.world.chunks.insert((0, 0), Arc::new(center));
            game.block_ticks
                .add_empty_chunk(ChunkPos::new(0, 0))
                .unwrap();
            assert!(game.run_command("difficulty normal"));
            assert!(game.run_command("forceload add 0 0"));
            for x in -1..=1 {
                for z in -1..=1 {
                    if x == 0 && z == 0 {
                        continue;
                    }
                    let mut chunk = Chunk::empty(x, z);
                    chunk.lit = true;
                    game.world.chunks.insert((x, z), Arc::new(chunk));
                    game.block_ticks
                        .add_empty_chunk(ChunkPos::new(x, z))
                        .unwrap();
                }
            }
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(2.5, 200.0, 2.5)).unwrap());
            game.load_ticking_neighbourhood(0, 0);
            game.creative = true;
            assert!(game.run_command("fill 0 199 0 31 199 31 stone"));
            game.world.random.set_seed(255);
            game.update_chunk_tickets();
            assert!(crate::game::ticking_chunk(&game.world, 0, 0));
            assert!(game.tickets.levels().block_ticking(0, 0));
            test(&mut game);
        });
    }
    fn mob_index(game: &Game<'_>, n: i32) -> usize {
        let id = game
            .persist
            .uuids
            .iter()
            .find_map(|(id, u)| (*u == [255, 1, 0, n]).then_some(*id))
            .unwrap();
        game.mobs.iter().position(|m| m.id == id).unwrap()
    }
    /// `ServerLevel.tickPassenger`: the pig was pushed west out of its lazy
    /// cart's chunk into a ticking one (#18069). Vanilla neither reseats it
    /// (`positionRider` runs in the cart's tick, which does not run) nor
    /// ticks it on its own, and the riding link survives until the cart's
    /// chunk ticks again.
    #[test]
    #[ignore = "daily"]
    fn displaced_pig_stays_linked_to_a_lazy_minecart() {
        with_game(|game| {
            game.player = None;
            game.load_ticking_neighbourhood(1, 0);
            game.update_chunk_tickets();
            assert!(game.entity_ticking_area()(15, 4));
            assert!(!game.entity_ticking_area()(16, 4));
            assert!(game.tickets.levels().block_ticking(1, 0));

            assert!(game.run_command(
                r#"summon minecart 16.5 200 4.5 {Passengers:[{id:"minecraft:pig",UUID:[I;255,1,0,3],NoAI:1b}]}"#
            ));
            let pig = mob_index(game, 3);
            let cart = game.carts[0].id;
            assert_eq!(game.mobs[pig].extra.mount, Some(cart));

            // The pig has just been pushed across the boundary by a piston.
            let displaced = Vec3::new(15.5, 200.1875, 4.5);
            let velocity = Vec3::new(-1.0, 0.0, 0.0);
            game.mobs[pig].position = displaced;
            game.mobs[pig].velocity = velocity;
            let age = game.mobs[pig].age;
            game.tick_creature_entities().unwrap();
            let pig = mob_index(game, 3);
            assert_eq!(
                game.mobs[pig].age, age,
                "the lazy cart's passenger does not tick"
            );
            assert_eq!(game.mobs[pig].position, displaced);
            assert_eq!(game.mobs[pig].velocity, velocity);
            assert_eq!(game.mobs[pig].extra.mount, Some(cart));

            // Once the cart's chunk entity-ticks again, it seats the pig.
            assert!(game.run_command("forceload add 16 0"));
            game.update_chunk_tickets();
            assert!(game.entity_ticking_area()(16, 4));
            game.sync_riders();
            let pig = mob_index(game, 3);
            assert_eq!(game.mobs[pig].position.x, 16.5);
            assert_eq!(game.mobs[pig].velocity, Vec3::ZERO);
            assert_eq!(game.mobs[pig].extra.mount, Some(cart));

            // A cart moving under its own tick can seat its rider on the
            // lazy side on the way out, before both stop ticking.
            assert!(game.run_command("forceload remove 16 0"));
            game.update_chunk_tickets();
            game.carts.update(0, |cart| {
                cart.position = Vec3::new(15.9, 200.0, 4.5);
                cart.velocity = Vec3::new(0.4, 0.0, 0.0);
            });
            let pig = mob_index(game, 3);
            game.mobs[pig].position = displaced;
            game.tick_carts();
            let crossed = game.carts[0].position;
            assert!(crossed.x >= 16.0, "{crossed:?}");
            game.sync_riders();
            let pig = mob_index(game, 3);
            assert_eq!(game.mobs[pig].position.x, crossed.x);
            assert_eq!(game.mobs[pig].extra.mount, Some(cart));
        });
    }
    #[test]
    #[ignore = "daily"]
    fn displaced_rider_stays_linked_to_a_lazy_mob_vehicle() {
        with_game(|game| {
            game.player = None;
            game.load_ticking_neighbourhood(1, 0);
            game.update_chunk_tickets();
            assert!(game.entity_ticking_area()(15, 4));
            assert!(!game.entity_ticking_area()(16, 4));

            assert!(game.run_command(
                r#"summon horse 16.5 200 4.5 {UUID:[I;255,1,0,4],NoAI:1b,Tame:1b,Passengers:[{id:"minecraft:zombie",UUID:[I;255,1,0,5],NoAI:1b}]}"#
            ));
            let rider = mob_index(game, 5);
            let horse = game.mobs[mob_index(game, 4)].id;
            assert_eq!(game.mobs[rider].extra.mount, Some(horse));

            let displaced = Vec3::new(15.5, 201.0, 4.5);
            let velocity = Vec3::new(-1.0, 0.0, 0.0);
            game.mobs[rider].position = displaced;
            game.mobs[rider].velocity = velocity;
            let age = game.mobs[rider].age;
            game.tick_creature_entities().unwrap();
            let rider = mob_index(game, 5);
            assert_eq!(
                game.mobs[rider].age, age,
                "a lazy mount's rider does not tick"
            );
            assert_eq!(game.mobs[rider].position, displaced);
            assert_eq!(game.mobs[rider].extra.mount, Some(horse));

            assert!(game.run_command("forceload add 16 0"));
            game.update_chunk_tickets();
            assert!(game.entity_ticking_area()(16, 4));
            game.sync_riders();
            let rider = mob_index(game, 5);
            assert_eq!(game.mobs[rider].position.x, 16.5);
            assert_eq!(game.mobs[rider].extra.mount, Some(horse));
        });
    }
    #[test]
    #[ignore = "daily"]
    fn h255_real_honey_piston_lifecycle_clears_mob_ground_before_second_drag() {
        with_game(|game| {
            game.world.game_time = 0;
            for cmd in [
                "gamerule spawn_mobs false",
                "gamerule random_tick_speed 0",
                "gamerule advance_time false",
                "setblock 3 201 4 piston[facing=east]",
                "setblock 4 201 4 honey_block",
                "setblock 4 201 12 honey_block",
                "setblock 12 200 12 piston[facing=up]",
                "setblock 12 201 12 stone",
                "summon husk 4.5 202 4.5 {UUID:[I;255,1,0,1],Health:10f,NoAI:1b,NoGravity:1b,OnGround:1b,Motion:[0d,0d,0d]}",
                "summon husk 4.5 202 12.5 {UUID:[I;255,1,0,2],Health:10f,NoAI:1b,NoGravity:1b,OnGround:1b,Motion:[0d,0d,0d]}",
                "summon husk 12.5 202 12.5 {UUID:[I;255,1,0,3],Health:10f,NoAI:1b,NoGravity:1b,OnGround:0b,Motion:[0d,0d,0d]}",
            ] {
                assert!(game.run_command(cmd), "{cmd}");
            }
            let main = mob_index(game, 1);
            let idle = mob_index(game, 2);
            let vertical = mob_index(game, 3);
            let id = game.mobs[main].id;
            let age = game.mobs[main].age;
            assert!(game.mobs[main].on_ground);
            assert!(game.mobs[idle].on_ground);
            assert!(!game.mobs[vertical].on_ground);
            assert_eq!(game.mobs[main].position, Vec3::new(4.5, 202.0, 4.5));
            assert_eq!(
                game.res
                    .facts()
                    .get(game.world.block(4, 201, 4))
                    .name
                    .as_ref(),
                "minecraft:honey_block"
            );
            assert!(game.run_command("setblock 3 201 5 redstone_block"));
            assert!(game.run_command("setblock 13 200 12 redstone_block"));
            let mut failures = Vec::new();
            for tick in 1..=2 {
                game.world.game_time += 1;
                game.update_chunk_tickets();
                assert!(game.entity_ticking_area()(4, 4));
                game.tick_blocks().unwrap();
                game.tick_creature_entities().unwrap();
                // Real block-entity ticker generates and drains the piston pushes.
                game.tick_moving_pistons().unwrap();
                let p = game
                    .block_ticks
                    .moving_pistons
                    .iter()
                    .find(|(p, _)| *p == BlockPos::new(5, 201, 4))
                    .expect("real moving honey block");
                assert_eq!(p.1.progress, 0.5 * tick as f32);
                assert_eq!(
                    p.1.moved_state,
                    game.pack
                        .assets
                        .registry
                        .default_state("minecraft:honey_block")
                        .unwrap()
                );
                assert_eq!(game.mobs[main].id, id);
                assert_eq!(game.uuid_for(id), [255, 1, 0, 1]);
                assert_eq!(game.mobs[main].age, age + tick);
                assert!(game.mobs[main].no_ai);
                assert_eq!(game.mobs[main].health, 10.0);
                assert_eq!(game.mobs[main].velocity, Vec3::ZERO);
                if game.mobs[main].on_ground {
                    failures.push(format!("tick{tick}: actual Mob still grounded"));
                }
                if game.mobs[main].position != Vec3::new(5.0, 202.0, 4.5) {
                    failures.push(format!(
                        "tick{tick}: position {:?}",
                        game.mobs[main].position
                    ));
                }
                if game.mob_tree_nbt(main).get("OnGround") != Some(&horizon_core::nbt::Tag::Byte(0))
                {
                    failures.push(format!("tick{tick}: saved ground is stale"));
                }
                assert_eq!(game.mobs[idle].position, Vec3::new(4.5, 202.0, 12.5));
                assert!(game.mobs[idle].on_ground);
                assert_eq!(
                    game.mobs[vertical].position,
                    Vec3::new(12.5, if tick == 1 { 202.51 } else { 203.01 }, 12.5)
                );
                assert!(!game.mobs[vertical].on_ground);
            }
            assert!(
                failures.is_empty(),
                "actual lifecycle failures: {failures:#?}"
            );
        });
    }
    // Added source/unit controls; these do not extend the Java live contract.
    fn added_mob(game: &mut Game<'_>, n: i32, kind: &str, no_ai: bool, x: f64) -> usize {
        let tame = if kind == "horse" { ",Tame:1b" } else { "" };
        assert!(game.run_command(&format!("summon {kind} {x} 202 4.5 {{UUID:[I;255,1,0,{n}],Health:10f,NoAI:{}b,NoGravity:1b,OnGround:1b,Motion:[0d,0d,0d]{tame}}}",i32::from(no_ai))));
        let i = mob_index(game, n);
        assert_eq!(game.mobs[i].no_ai, no_ai);
        assert!(game.mobs[i].on_ground);
        assert_eq!(game.uuid_for(game.mobs[i].id), [255, 1, 0, n]);
        i
    }
    fn added_push(game: &mut Game<'_>, i: usize, movement: Vec3) {
        let m = &game.mobs[i];
        let (bounds, at, step, ground) = (
            m.bounds(),
            [m.position.x, m.position.z],
            m.max_up_step(&game.motion.attributes),
            m.on_ground,
        );
        game.move_pushed(
            MoveWho::Entity(EntityHandle::Mob(i)),
            bounds,
            at,
            step,
            ground,
            movement,
            Direction::East,
            &mut Vec::new(),
        );
    }
    /// `PistonMovingBlockEntity.moveEntityByPiston` checks the pushed body's
    /// blocks immediately, even when only its edge enters water.
    #[test]
    #[ignore = "daily"]
    fn a_piston_push_into_water_breaks_a_mobs_fall_immediately() {
        with_game(|game| {
            assert!(game.run_command("setblock 5 202 4 water"));
            for (n, x, fall) in [(1, 4.5, 0.0), (2, 8.5, 5.0)] {
                let i = added_mob(game, n, "pig", true, x);
                game.mobs[i].fall_distance = 5.0;
                added_push(game, i, Vec3::new(0.25, 0.0, 0.0));
                assert_eq!(game.mobs[i].position.x, x + 0.25);
                assert_eq!(game.mobs[i].fall_distance, fall, "at x={x}");
            }
        });
    }

    /// The final quarter block raises the dry landing from one point of
    /// damage to two. The shallow water first touched on landing erases both.
    #[test]
    #[ignore = "daily"]
    fn a_downward_piston_push_checks_the_fall_when_the_mob_lands() {
        with_game(|game| {
            assert!(game.run_command("setblock 4 200 4 water[level=7]"));
            for (n, x, health) in [(1, 4.5, 10.0), (2, 8.5, 8.0)] {
                let i = added_mob(game, n, "pig", true, x);
                game.mobs[i].position.y = 200.25;
                game.mobs[i].on_ground = false;
                game.mobs[i].fall_distance = 4.875;
                added_push(game, i, Vec3::new(0.0, -0.5, 0.0));
                assert_eq!(game.mobs[i].position.y, 200.0);
                assert_eq!(game.mobs[i].fall_distance, 0.0);
                assert_eq!(game.mobs[i].health, health, "at x={x}");
            }
        });
    }

    /// The native `Entity.move(SELF)` displacement takes the x leg first.
    /// The second pig's straight diagonal would hit water, but its actual path is dry.
    #[test]
    #[ignore = "daily"]
    fn a_mod_move_breaks_a_fall_only_on_the_axes_it_crosses() {
        with_game(|game| {
            assert!(game.run_command("setblock 6 202 4 water"));
            assert!(game.run_command("setblock 10 202 6 water"));
            for (n, x, fall) in [(1, 4.5, 0.0), (2, 8.5, 5.0)] {
                let i = added_mob(game, n, "pig", true, x);
                game.mobs[i].fall_distance = 5.0;
                let pig = game.entity(game.mobs[i].id).unwrap();
                assert!(game.entity_move_self(pig, [3.0, 0.0, 3.0]));
                assert_eq!(game.mobs[i].position, Vec3::new(x + 3.0, 202.0, 7.5));
                assert_eq!(game.mobs[i].fall_distance, fall, "at x={x}");
            }
        });
    }

    /// `Entity.move(PISTON, …)` of a stand a cobweb holds: the push is not scaled, but it
    /// uses up the multiplier and stops the stand, so its next own move is free.
    #[test]
    #[ignore = "daily"]
    fn a_piston_push_of_a_stuck_stand_is_whole_and_clears_the_multiplier() {
        with_game(|game| {
            assert!(game.run_command("summon armor_stand 8.5 202 4.5 {Motion:[0d,0d,0d]}"));
            let web = Vec3::new(0.25, f64::from(0.05_f32), 0.25);
            let stand = &mut game.armor_stands[0];
            stand.stuck = web;
            stand.velocity = Vec3::new(0.1, 0.0, 0.0);
            let (bounds, at, ground) = (
                stand.bounds(),
                [stand.position.x, stand.position.z],
                stand.on_ground,
            );
            game.move_pushed(
                MoveWho::Entity(EntityHandle::ArmorStand(0)),
                bounds,
                at,
                0.0,
                ground,
                Vec3::new(0.3, 0.0, 0.0),
                Direction::East,
                &mut Vec::new(),
            );
            let stand = &game.armor_stands[0];
            assert!(
                (stand.position.x - 8.8).abs() < 1.0e-9,
                "the whole push: x {}",
                stand.position.x
            );
            assert_eq!(stand.stuck, Vec3::ZERO, "the push used the multiplier");
            assert_eq!(stand.velocity, Vec3::ZERO, "and stopped the stand");
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_spectral_arrow_under_two_moving_glass_blocks_falls_on_the_first_push() {
        with_game(|game| {
            let tick = |game: &mut Game<'_>| {
                game.world.game_time += 1;
                game.update_chunk_tickets();
                game.tick_blocks().unwrap();
                game.tick_creature_entities().unwrap();
                game.tick_moving_pistons().unwrap();
            };
            assert!(game.run_command("setblock 3 210 4 piston[facing=east]"));
            assert!(game.run_command("fill 4 210 4 5 210 4 white_stained_glass"));
            assert!(game.run_command("summon spectral_arrow 4.99 208.7 4.5 {Motion:[0d,1.5d,0d]}"));
            tick(game);
            tick(game);
            let arrow = &game.creatures.projectiles[0];
            assert!(arrow.arrow.as_ref().unwrap().in_ground);

            // In 26.4.1 the near glass pushes the arrow right under the far
            // glass. Neither block holds it there during the same push.
            assert!(game.run_command("setblock 2 210 4 redstone_block"));
            tick(game);
            let arrow = &game.creatures.projectiles[0];
            assert!((arrow.position.x - 5.5).abs() < 1.0e-9);
            assert!(!arrow.arrow.as_ref().unwrap().in_ground);
            assert!(!arrow.stuck);
        });
    }

    /// `AbstractArrow.move` after a push the collisions cut to nothing: a stuck
    /// arrow with nothing within 0.06 of it starts falling all the same.
    #[test]
    #[ignore = "daily"]
    fn a_stuck_arrow_whose_push_a_wall_stops_falls_when_nothing_holds_it() {
        with_game(|game| {
            assert!(game.run_command("setblock 6 202 4 minecraft:stone"));
            game.creatures.projectiles.clear();
            assert!(game.run_command("summon minecraft:arrow 5.75 202.5 4.5 {NoGravity:0b}"));
            let i = game
                .creatures
                .projectiles
                .iter()
                .position(|p| p.arrow.is_some())
                .expect("the arrow");
            game.creatures.projectiles.update(i, |p| {
                p.velocity = Vec3::ZERO;
                p.stuck = true;
                p.arrow.as_mut().unwrap().in_ground = true;
            });
            let p = &game.creatures.projectiles[i];
            let (bounds, at) = (p.bounds(), [p.position.x, p.position.z]);
            let before = p.position;
            game.move_pushed(
                MoveWho::Entity(EntityHandle::Projectile(i)),
                bounds,
                at,
                0.0,
                false,
                Vec3::new(0.3, 0.0, 0.0),
                Direction::East,
                &mut Vec::new(),
            );
            let p = &game.creatures.projectiles[i];
            assert_eq!(p.position, before, "the stone stops the push");
            assert!(
                !p.arrow.as_ref().unwrap().in_ground,
                "nothing holds it, so it falls"
            );
        });
    }
    /// `moveEntityByPiston`'s `applyEffectsFromBlocks` returns for an entity
    /// without physics (`Entity.isAffectedByBlocks`): honey beside the push
    /// slides a falling arrow, not one with `noPhysics`.
    #[test]
    #[ignore = "daily"]
    fn a_pushed_arrow_without_physics_ignores_the_honey_beside_it() {
        with_game(|game| {
            assert!(game.run_command("setblock 6 202 4 minecraft:honey_block"));
            let mut pushed = |no_physics: bool| {
                game.creatures.projectiles.clear();
                assert!(game.run_command("summon minecraft:arrow 7.22 202.3 4.4"));
                let i = game
                    .creatures
                    .projectiles
                    .iter()
                    .position(|p| p.arrow.is_some())
                    .expect("the arrow");
                game.creatures.projectiles.update(i, |p| {
                    p.velocity = Vec3::new(0.0, -0.5, 0.0);
                    p.arrow.as_mut().unwrap().no_physics = no_physics;
                });
                let p = &game.creatures.projectiles[i];
                let (bounds, at) = (p.bounds(), [p.position.x, p.position.z]);
                game.move_pushed(
                    MoveWho::Entity(EntityHandle::Projectile(i)),
                    bounds,
                    at,
                    0.0,
                    false,
                    Vec3::new(0.0, 0.0, 0.1),
                    Direction::South,
                    &mut Vec::new(),
                );
                game.creatures.projectiles[i].velocity
            };
            assert_eq!(pushed(false), Vec3::new(0.0, -0.12740000247955321, 0.0));
            assert_eq!(pushed(true), Vec3::new(0.0, -0.5, 0.0));
        });
    }
    /// `moveEntityByPiston` applies the block effects itself: frogspawn breaks in the push of a
    /// falling block that takes it out of the cell, before its own tick, and not in a push of TNT.
    #[test]
    #[ignore = "daily"]
    fn a_piston_pushes_a_falling_block_through_frogspawn() {
        with_game(|game| {
            let mut spawn_is_left = |entity: &str| {
                assert!(game.run_command("setblock 5 202 4 minecraft:frogspawn"));
                assert!(game.run_command(&format!("summon minecraft:{entity}")));
                let handle = game
                    .entity_handles()
                    .into_iter()
                    .find(|h| matches!(h, EntityHandle::Falling(_) | EntityHandle::Tnt(_)))
                    .expect("the pushed entity");
                let (bounds, at) = with_entity!(game, handle, e => (e.bounds(), e.position()));
                game.move_pushed(
                    MoveWho::Entity(handle),
                    bounds,
                    [at.x, at.z],
                    0.0,
                    false,
                    Vec3::new(0.51, 0.0, 0.0),
                    Direction::East,
                    &mut Vec::new(),
                );
                let left = game.world.block(5, 202, 4);
                game.falling.clear();
                game.tnts.clear();
                &*game.res.facts().get(left).name == "minecraft:frogspawn"
            };
            let sand = "falling_block 6.4 202 4.5 {BlockState:\"minecraft:sand\",Time:1}";
            assert!(!spawn_is_left(sand));
            assert!(spawn_is_left("tnt 6.4 202 4.5"));
        });
    }
    #[test]
    #[ignore = "daily"]
    fn a_client_zero_move_keeps_the_last_vertical_contact() {
        with_role_game(crate::game::execution_role::ExecutionRole::Client, |game| {
            assert!(game.run_command("setblock 10 199 4 air"));
            assert!(game.run_command("setblock 11 199 4 blue_ice"));
            assert!(game.run_command("summon tnt 10.96 200 4.5 {fuse:80}"));
            let area = game.tnts[0].bounds();
            game.lid_push(Lid::Box, area, Vec3::new(0.0, -0.1, 0.0));
            assert!(game.run_command("setblock 10 199 4 gold_block"));
            game.lid_push(Lid::Box, area, Vec3::ZERO);
            let tnt = &game.tnts[0];
            assert!(tnt.on_ground);
            let on = game.legacy_on_pos(tnt.position, tnt.support.supporting_block);
            assert_eq!([on.x, on.y, on.z], [11, 199, 4]);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn h255_added_tnt_authority_and_exhausted_budget() {
        use crate::game::execution_role::ExecutionRole;
        for role in [
            ExecutionRole::Client,
            ExecutionRole::IntegratedServer,
            ExecutionRole::DedicatedServer,
        ] {
            with_role_game(role, |game| {
                assert!(game.run_command("setblock 5 199 5 slime_block"));
                assert!(
                    game.run_command("summon tnt 5.5 200.5 5.5 {fuse:80,Motion:[0d,-0.4d,0d]}")
                );
                let push = |game: &mut Game<'_>, movement| {
                    let tnt = &game.tnts[0];
                    game.move_pushed(
                        MoveWho::Entity(EntityHandle::Tnt(0)),
                        tnt.bounds(),
                        [tnt.position.x, tnt.position.z],
                        0.0,
                        tnt.on_ground,
                        movement,
                        Direction::Down,
                        &mut Vec::new(),
                    );
                };
                push(game, Vec3::ZERO);
                assert_eq!(game.tnts[0].position.y, 200.5);
                assert_eq!(game.tnts[0].velocity.y, -0.4);
                push(game, Vec3::new(0.0, -0.51, 0.0));
                let expected = if role.is_client() {
                    0.0_f64
                } else {
                    0.3510000138133766
                };
                assert_eq!(game.tnts[0].velocity.y.to_bits(), expected.to_bits());
                game.tnts[0].position.y = 200.5;
                game.tnts[0].velocity.y = -0.4;
                push(game, Vec3::new(0.0, -0.51, 0.0));
                assert_eq!(game.tnts[0].position.y, 200.5);
                assert_eq!(game.tnts[0].velocity.y, -0.4);
            });
        }
    }
    #[test]
    #[ignore = "daily"]
    fn h255_added_no_request_and_exhausted_budget_keep_state() {
        with_game(|game| {
            let i = added_mob(game, 20, "horse", true, 8.5);
            added_push(game, i, Vec3::ZERO);
            assert!(game.mobs[i].on_ground);
            assert_eq!(game.mobs[i].position, Vec3::new(8.5, 202.0, 4.5));
            assert!(game.run_command("ride @s mount 000000ff-0000-0001-0000-000000000014"));
            assert_eq!(game.riding, Some(game.mobs[i].id));
            added_push(game, i, Vec3::new(0.51, 0.0, 0.0));
            assert!(game.mobs[i].on_ground, "occupied path remains excluded");
            assert_eq!(game.mobs[i].position, Vec3::new(9.01, 202.0, 4.5));
            assert!(game.run_command("setblock 9 201 4 slime_block"));
            game.mobs[i].position.y = 202.25;
            game.mobs[i].velocity = Vec3::new(0.0, -1.0, 0.0);
            game.mobs[i].sync_position = false;
            added_push(game, i, Vec3::new(0.0, -0.5, 0.0));
            assert_eq!(
                game.mobs[i].velocity.y, 0.0,
                "occupied restitution stays outside this slice"
            );
            assert!(!game.mobs[i].sync_position);
            assert!(game.run_command("ride @s dismount"));
            assert!(game.riding.is_none());
            assert!(game.mobs[i].rider.is_none());
            assert!(game.mobs[i].extra.rider.is_none());
            assert!(game.mobs[i].extra.mount.is_none());
            assert!(!game.mobs[i].extra.passenger);
            let before = game.mobs[i].position;
            added_push(game, i, Vec3::new(0.25, 0.0, 0.0));
            assert_eq!(
                game.mobs[i].position, before,
                "real same-tick piston budget is exhausted"
            );
            assert!(
                game.mobs[i].on_ground,
                "limitedZERO precedes the ground update"
            );
        });
    }
    #[test]
    #[ignore = "daily"]
    fn h255_added_blocked_request_updates_ground_before_tiny_return() {
        with_game(|game| {
            assert!(game.run_command("fill 9 202 4 9 204 4 stone"));
            // Match the existing Mob::bounds_at f32 width boundary exactly.
            let width = game.res.mob_types().get("minecraft:husk").unwrap().width as f32;
            let x = 9.0 - f64::from(width) * 0.5;
            let i = added_mob(game, 21, "husk", true, x);
            assert_eq!(game.mobs[i].bounds().max_position().x, 9.0);
            let before = game.mobs[i].position;
            added_push(game, i, Vec3::new(0.25, 0.0, 0.0));
            assert_eq!(
                game.mobs[i].position, before,
                "actual loaded wall blocks the nonzero request"
            );
            assert!(
                !game.mobs[i].on_ground,
                "Entity.move ground ordering, source/unit-only coverage"
            );
        });
    }
    #[test]
    #[ignore = "daily"]
    fn h255_added_client_role_ai_and_vertical_ground_state() {
        use crate::game::execution_role::ExecutionRole as Role;
        for (role, no_ai, movement, on_ground) in [
            (Role::Client, true, Vec3::new(0.25, 0.0, 0.0), true),
            (
                Role::IntegratedServer,
                false,
                Vec3::new(0.25, 0.0, 0.0),
                true,
            ),
            (
                Role::IntegratedServer,
                true,
                Vec3::new(0.0, 0.25, 0.0),
                false,
            ),
        ] {
            with_role_game(role, |game| {
                let i = added_mob(game, 22, "husk", no_ai, 8.5);
                let before = game.mobs[i].position;
                added_push(game, i, movement);
                assert_eq!(game.mobs[i].position, before.add_vector(movement));
                assert_eq!(game.mobs[i].on_ground, on_ground);
            });
        }
    }

    #[test]
    #[ignore = "daily"]
    fn h255_added_partial_push_reads_slime_after_the_position_changes() {
        with_game(|game| {
            assert!(game.run_command("setblock 8 201 4 slime_block"));
            let i = added_mob(game, 23, "iron_golem", true, 8.5);
            game.mobs[i].position.y = 202.25;
            game.mobs[i].velocity = Vec3::new(0.0, -1.0, 0.0);
            game.mobs[i].sync_position = false;
            added_push(game, i, Vec3::new(0.0, -0.5, 0.0));
            assert_eq!(game.mobs[i].position, Vec3::new(8.5, 202.0, 4.5));
            assert!(game.mobs[i].velocity.y > 0.9);
            assert!(game.mobs[i].sync_position);
        });
    }
}

#[cfg(test)]
mod lid_push_tests {
    use super::Lid;
    use super::h255_mob_piston_ground_tests::with_game;
    use crate::game::Game;
    use horizon_client::mobs::{MobEvent, Species};
    use horizon_core::geometry::{Aabb, Vec3};

    /// The fall is clipped against the blue ice before the horizontal step
    /// puts the entire box over air. The landing surface still supplies drag.
    #[test]
    #[ignore = "daily"]
    fn item_and_orb_keep_the_landing_surface_for_friction() {
        with_game(|game| {
            assert!(game.run_command("fill 9 199 4 10 199 4 air"));
            assert!(game.run_command("setblock 11 199 4 blue_ice"));
            assert!(
                game.run_command(
                    r#"summon item 10.96 200 4.5 {Item:{id:"minecraft:stone",count:1}}"#
                )
            );
            let motion = Vec3::new(-0.75, 0.0, 0.0);
            let mut item = game.dropped[0].clone();
            let mut orb = horizon_client::entities::ExperienceOrb::new(1, item.position, motion, 1);
            item.velocity = motion;
            let step = item.tick_move(
                &game.world,
                game.res.facts(),
                game.collision,
                false,
                (0.0, 0.0),
                &[],
                None,
                None,
                &game.loop_context,
            );
            item.tick_settle(
                &game.world,
                game.res.facts(),
                false,
                step,
                Some(game.world_movement()),
                &game.loop_context,
            );
            orb.tick_among(
                &game.world,
                game.res.facts(),
                game.collision,
                None,
                true,
                &mut || 0.0,
                None,
                &game.motion.fluids,
                &game.loop_context,
                &mut |_, _| {},
                &[],
            );
            let expected = motion.x * f64::from(0.98_f32 * 0.989_f32);
            assert_eq!(item.velocity.x, expected);
            assert_eq!(orb.velocity.x, expected);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn pushed_bodies_keep_the_landing_block_until_the_next_move() {
        use crate::game::entity::{Entity as _, with_entity};
        with_game(|game| {
            assert!(game.run_command("fill 9 199 4 10 199 22 air"));
            assert!(game.run_command("fill 11 199 4 11 199 22 blue_ice"));
            let kinds = [
                "item",
                "experience_orb",
                "oak_boat",
                "minecart",
                "arrow",
                "firework_rocket",
                "tnt",
                "falling_block",
                "trident",
            ];
            for (i, kind) in kinds.iter().enumerate() {
                let z = 4.5 + 2.0 * i as f64;
                let at = [10.96, 200.0, z];
                match *kind {
                    "trident" => {
                        let id = game.take_entity_id();
                        game.tridents.push(crate::game::trident::ThrownTrident::remote(
                            id, Vec3::new(at[0], at[1], z), 10.0, 0.0,
                        ));
                    }
                    "falling_block" => assert!(game.run_command(&format!(
                        r#"summon falling_block 10.96 200 {z} {{BlockState:"minecraft:gravel",Time:1}}"#
                    ))),
                    "experience_orb" => assert!(game.run_command(&format!("summon experience_orb 10.96 200 {z}"))),
                    _ => {
                        let data = if *kind == "item" {
                            r#"{Item:{id:"minecraft:stone",count:1}}"#
                        } else {
                            "{}"
                        };
                        game.summon_with_nbt(&format!("minecraft:{kind}"), at, data).unwrap();
                    }
                }
            }
            // The body centres are in column 10, but only the edge of the
            // box in column 11 is supported. Exercise the public ground reads.
            let mut output = std::env::var_os("HORIZON_BODY_SUPPORT_OUTPUT")
                .map(|path| std::fs::File::create(path).unwrap());
            let mut check = |game: &Game<'_>, stage: &str, grounded, x, y| {
                let mut samples = [None; 9];
                for handle in game.entity_handles() {
                    let (id, p) = with_entity!(game, handle, e => (e.id(), e.position()));
                    let i = ((p.z - 4.5) / 2.0) as usize;
                    let name = kinds[i];
                    let e = game.entity(id).unwrap();
                    let on = [x, y, p.z.floor() as i32];
                    let ground = game.entity_on_ground(e).unwrap();
                    let block = game.entity_on_block(e).unwrap();
                    assert_eq!(ground, grounded, "{stage}: {name}");
                    assert_eq!(block, on, "{stage}: {name}");
                    samples[i] = Some((ground, block));
                }
                for sample in samples {
                    let (ground, [x, y, z]) = sample.expect("body present");
                    if let Some(file) = output.as_mut() {
                        use std::io::Write;
                        writeln!(file, "{stage} {ground} {x} {y} {z}").unwrap();
                    }
                }
            };
            let swept = area(9.0, 4.0, 12.0, 22.0);
            game.lid_push(Lid::Box, swept, Vec3::new(0.0, -0.1, 0.0));
            check(game, "land", true, 11, 199);
            // Three ItemEntity.tick rounds skip move. A fresh lookup would
            // prefer the new gold immediately; the other bodies stay idle.
            assert!(game.run_command("fill 10 199 4 10 199 22 gold_block"));
            game.ticked_entities_through = game.next_entity;
            let item = game.dropped.iter_mut().next().unwrap();
            item.ticks = 4 - item.id % 4;
            item.velocity = Vec3::ZERO;
            for _ in 0..3 {
                game.tick_items();
                check(game, "idle", true, 11, 199);
            }
            game.tick_items();
            let item = game.entity(game.dropped[0].id).unwrap();
            assert_eq!(game.entity_on_block(item), Some([10, 199, 4]));
            // An actual zero move on the authoritative side clears support.
            game.lid_push(Lid::Box, swept, Vec3::ZERO);
            check(game, "zero", false, 10, 199);
            assert!(game.run_command("fill 10 199 4 10 199 22 air"));
            // The end footprint is over air. The fall was still stopped by ice.
            game.lid_push(Lid::Box, swept, Vec3::new(-0.75, -0.1, 0.0));
            check(game, "edge", true, 11, 199);
            game.lid_push(Lid::Box, swept, Vec3::new(0.0, 0.25, 0.0));
            check(game, "up", false, 10, 200);
        });
    }

    /// A shulker standing out of the way, whose lid pushes in the tests.
    fn shulker(game: &mut Game<'_>) -> u32 {
        assert!(game.run_command("summon minecraft:shulker 24 200 24 {NoAI:1b}"));
        game.mobs
            .iter()
            .find(|m| m.species() == Species::Shulker)
            .expect("the shulker")
            .id
    }

    /// The box a lid swept, from (x0, 200, z0) to (x1, 201, z1).
    fn area(x0: f64, z0: f64, x1: f64, z1: f64) -> Aabb {
        Aabb::new(Vec3::new(x0, 200.0, z0), Vec3::new(x1, 201.0, z1))
    }

    fn item_y(game: &Game<'_>) -> f64 {
        game.dropped.iter().next().expect("the item").position.y
    }

    fn arrow_y(game: &Game<'_>) -> f64 {
        let arrow = game
            .creatures
            .projectiles
            .iter()
            .find(|p| p.arrow.is_some());
        arrow.expect("the arrow").position.y
    }

    /// `Shulker.onPeekAmountChange` moves every entity it meets with
    /// `Entity.move(MoverType.SHULKER, …)`, so a dropped item, a boat and an
    /// arrow rise with the lid as a mob does: each by the whole 0.25 up, as
    /// nothing is above them.
    #[test]
    #[ignore = "daily"]
    fn a_shulker_lid_pushes_an_item_a_boat_and_a_projectile() {
        with_game(|game| {
            let shulker = shulker(game);
            assert!(game.run_command(
                "summon minecraft:item 10.5 200 10.5 {Item:{id:\"minecraft:stone\",count:1}}"
            ));
            assert!(game.run_command("summon minecraft:oak_boat 13.5 200 10.5"));
            assert!(game.run_command("summon minecraft:arrow 16.5 200 10.5 {NoGravity:1b}"));
            game.handle_mob_events(vec![MobEvent::LidPush {
                shulker,
                area: area(9.0, 9.0, 18.0, 12.0),
                delta: [0.0, 0.25, 0.0],
            }])
            .unwrap();
            assert_eq!(item_y(game), 200.25, "the item rises with the lid");
            assert_eq!(
                game.boats[0].position.y, 200.25,
                "the boat rises with the lid"
            );
            assert_eq!(arrow_y(game), 200.25, "the arrow rises with the lid");
        });
    }

    /// `Entity.move` collides the push with the blocks: a stone a block above
    /// the floor stops a rising item at its 0.25 high box (201 - 0.25), a pig
    /// at its 0.9 high one and the player at its 1.8 high one, two blocks up,
    /// short of the whole 1.0 or 0.5 the lid asked for.
    #[test]
    #[ignore = "daily"]
    fn a_wall_stops_what_a_shulker_lid_pushes() {
        with_game(|game| {
            let shulker = shulker(game);
            assert!(game.run_command("setblock 10 201 10 minecraft:stone"));
            assert!(game.run_command("setblock 13 201 13 minecraft:stone"));
            assert!(game.run_command("setblock 2 202 2 minecraft:stone"));
            assert!(game.run_command(
                "summon minecraft:item 10.5 200 10.5 {Item:{id:\"minecraft:stone\",count:1}}"
            ));
            assert!(game.run_command("summon minecraft:pig 13.5 200 13.5 {NoAI:1b}"));
            let lid = Lid::Shulker(shulker);
            game.lid_push(lid, area(10.0, 10.0, 11.0, 11.0), Vec3::new(0.0, 1.0, 0.0));
            game.lid_push(lid, area(13.0, 13.0, 14.0, 14.0), Vec3::new(0.0, 0.5, 0.0));
            game.lid_push(lid, area(2.0, 2.0, 3.0, 3.0), Vec3::new(0.0, 0.5, 0.0));
            assert_eq!(item_y(game), 200.75, "the stone stops the item");
            let pig = game.mobs.iter().find(|m| m.species() == Species::Pig);
            let pig = pig.expect("the pig").position.y;
            let pig_height = f64::from(0.9_f32);
            assert!(
                (pig - (201.0 - pig_height)).abs() < 1.0e-9,
                "the stone stops the pig: {pig}"
            );
            let player = game.player.as_ref().unwrap().position.y;
            let player_height = f64::from(1.8_f32);
            assert!(
                (player - (202.0 - player_height)).abs() < 1.0e-9,
                "the stone stops the player: {player}"
            );
        });
    }

    fn dropped(game: &Game<'_>, item: &str) -> usize {
        game.dropped
            .iter()
            .filter(|d| &*d.stack.item == item)
            .count()
    }

    /// `BlockAttachedEntity.move`: a lid that moves a painting, an item frame
    /// or a cushion breaks it on the server (`kill`, then `dropItem(level,
    /// null)`): the painting drops a painting, the frame an item frame and
    /// the stick it held (drop chance 1), the white cushion a white cushion.
    /// `ItemFrame.move` leaves a fixed frame where it is, its stick in it.
    #[test]
    #[ignore = "daily"]
    fn a_shulker_lid_breaks_the_hanging_entities_it_meets() {
        with_game(|game| {
            let shulker = shulker(game);
            assert!(game.run_command(
                "summon minecraft:painting 10.5 200.5 10.5 {block_pos:[I;10,200,10],facing:2b,variant:\"minecraft:kebab\"}"
            ));
            assert!(game.run_command(
                "summon minecraft:item_frame 13.5 200.5 10.5 {Facing:2b,Item:{id:\"minecraft:stick\",count:1}}"
            ));
            assert!(game.run_command(
                "summon minecraft:item_frame 16.5 200.5 10.5 {Facing:2b,Fixed:1b,Item:{id:\"minecraft:stick\",count:1}}"
            ));
            assert!(game.run_command("summon minecraft:cushion 19.5 200 10.5"));
            assert_eq!(game.paintings.len(), 1);
            assert_eq!(game.item_frames.len(), 2);
            assert_eq!(game.cushions.len(), 1);
            game.handle_mob_events(vec![MobEvent::LidPush {
                shulker,
                area: area(9.0, 9.0, 21.0, 12.0),
                delta: [0.0, 0.25, 0.0],
            }])
            .unwrap();
            assert!(game.paintings.is_empty(), "the painting broke");
            assert_eq!(dropped(game, "minecraft:painting"), 1);
            assert_eq!(game.item_frames.len(), 1, "the loose frame broke");
            assert!(game.item_frames[0].fixed, "the fixed frame stays");
            assert!(game.item_frames[0].item.is_some(), "with its stick");
            assert_eq!(dropped(game, "minecraft:item_frame"), 1);
            assert_eq!(dropped(game, "minecraft:stick"), 1);
            assert!(game.cushions.is_empty(), "the cushion broke");
            assert_eq!(dropped(game, "minecraft:white_cushion"), 1);
        });
    }

    /// `isPassengerOfSameVehicle`: a shulker riding a boat leaves the boat
    /// and the player riding it where they are, on the server's walk and on a
    /// client's own player. Once the shulker rides nothing, the same lid
    /// lifts the client's player the whole 0.25.
    #[test]
    #[ignore = "daily"]
    fn a_shulker_lid_spares_what_shares_its_vehicle() {
        with_game(|game| {
            let shulker = shulker(game);
            assert!(game.run_command("summon minecraft:oak_boat 2.5 200 6.5"));
            let boat = game.boats[0].id;
            let i = game.mobs.iter().position(|m| m.id == shulker).unwrap();
            game.mobs[i].extra.mount = Some(boat);
            game.riding = Some(boat);
            let (around, lift) = (area(1.0, 1.0, 4.0, 8.0), Vec3::new(0.0, 0.25, 0.0));
            game.lid_push(Lid::Shulker(shulker), around, lift);
            assert_eq!(
                game.boats[0].position.y, 200.0,
                "the shulker's vehicle stays"
            );
            let player_y = |game: &Game<'_>| game.player.as_ref().unwrap().position.y;
            assert_eq!(player_y(game), 200.0, "its fellow passenger stays");
            game.lid_push_local(Lid::Shulker(shulker), around, lift);
            assert_eq!(player_y(game), 200.0, "a client's own player stays too");
            game.mobs[i].extra.mount = None;
            game.lid_push_local(Lid::Shulker(shulker), around, lift);
            assert_eq!(player_y(game), 200.25, "nothing shared: the lid lifts it");
        });
    }

    /// `Shulker.onPeekAmountChange` leaves out the entities with `noPhysics`
    /// (a NoGravity armor stand, a shulker bullet) and the other shulkers;
    /// a shulker box's lid has no such rule, and its `Entity.move` moves the
    /// stand the whole way (`noPhysics`: `setPos`).
    #[test]
    #[ignore = "daily"]
    fn a_shulker_lid_leaves_no_physics_bodies_and_shulkers_be() {
        with_game(|game| {
            let shulker = shulker(game);
            assert!(game.run_command("summon minecraft:armor_stand 10.5 200 10.5 {NoGravity:1b}"));
            assert!(game.run_command("summon minecraft:shulker_bullet 13.5 200 10.5"));
            assert!(game.run_command("summon minecraft:shulker 16 200 10 {NoAI:1b}"));
            let lid = area(9.0, 9.0, 18.0, 12.0);
            let lift = Vec3::new(0.0, 0.25, 0.0);
            game.lid_push(Lid::Shulker(shulker), lid, lift);
            assert_eq!(
                game.armor_stands[0].position.y, 200.0,
                "the stand has no physics"
            );
            let bullet = game
                .creatures
                .projectiles
                .iter()
                .next()
                .expect("the bullet");
            assert_eq!(bullet.position.y, 200.0, "the bullet has no physics");
            let other = game
                .mobs
                .iter()
                .find(|m| m.id != shulker)
                .expect("the other shulker");
            assert_eq!(other.position.y, 200.0, "a shulker is not pushed");
            game.lid_push(Lid::Box, lid, lift);
            assert_eq!(
                game.armor_stands[0].position.y, 200.25,
                "a box's lid moves the stand"
            );
        });
    }

    /// A general entity row with `PushReaction::IgnoreEntity` is skipped by a
    /// piston and by a shulker box's lid (`Lid::Box`), while a shulker mob's
    /// lid (`Lid::Shulker`) uses its own exclusions (`lid_spares`) and still
    /// moves it.
    #[test]
    #[ignore = "daily"]
    fn general_row_ignore_entity_skips_piston_and_box_but_shulker_lid_moves_it() {
        use super::super::general::{
            GeneralEntityRecord, GeneralTypeEnvelope, with_test_general_catalog,
        };
        use horizon_core::geometry::Direction;
        use horizon_core::position::BlockPos;
        use horizon_world::level::pistons::MovingPiston;
        let ignored_decl = mod_api::__private::GeneralEntityTypeDeclaration {
            mod_id: "testmod".into(),
            id: "testmod:anchored".into(),
            push_reaction: mod_api::PushReaction::IgnoreEntity,
            ..Default::default()
        };
        with_test_general_catalog(&[ignored_decl], || {
            with_game(|game| {
                let shulker = shulker(game);
                let record = GeneralEntityRecord {
                    position: [10.5, 200.0, 10.5],
                    velocity: [0.0; 3],
                    rotation: [0.0, 0.0],
                    on_ground: false,
                    uuid: [9, 8, 7, 6],
                    base: Default::default(),
                    custom_name: None,
                    custom_name_visible: false,
                    envelope: GeneralTypeEnvelope {
                        type_key: "testmod:anchored".into(),
                        payload_version: 1,
                        payload_bytes: Vec::new(),
                    },
                    passengers: Vec::new(),
                };
                game.load_general_tree(record.to_tag(), &mut None).unwrap();
                let before = game.resident_entities.general.rows[0].position;

                // Moving piston: ignored because push reaction is IgnoreEntity.
                let piston_pos = BlockPos::new(10, 200, 10);
                let piston = MovingPiston {
                    moved_state: game
                        .pack
                        .assets
                        .registry
                        .default_state("minecraft:stone")
                        .unwrap(),
                    direction: Direction::East,
                    extending: true,
                    source: false,
                    progress: 0.0,
                    progress_o: 0.0,
                    last_ticked: 0,
                    death_ticks: 0,
                    id: 1,
                };
                game.push_piston_entities(vec![(piston_pos, piston, 0.5)]);
                assert_eq!(
                    game.resident_entities.general.rows[0].position, before,
                    "a piston ignores a general row with IgnoreEntity"
                );

                // Shulker box lid: ignored because push reaction is IgnoreEntity.
                let lid = area(9.0, 9.0, 12.0, 12.0);
                let lift = Vec3::new(0.0, 0.25, 0.0);
                game.lid_push(Lid::Box, lid, lift);
                assert_eq!(
                    game.resident_entities.general.rows[0].position, before,
                    "a shulker box ignores a general row with IgnoreEntity"
                );

                // Shulker mob lid: moves the row because shulker lids do not check piston reaction.
                game.lid_push(Lid::Shulker(shulker), lid, lift);
                assert_eq!(
                    game.resident_entities.general.rows[0].position.y,
                    before.y + 0.25,
                    "a shulker mob's lid moves a general row with IgnoreEntity"
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn piston_and_lid_push_update_collision_flags_for_mob_guest_and_player() {
        use crate::game::{
            entity::EntityHandle, move_gate::MoveWho, native_guest_turn_tests::with_guests,
        };
        use horizon_client::chunk::Chunk;
        use horizon_core::geometry::Direction;
        use std::sync::Arc;

        with_guests(|game| {
            if !game.world.chunks.contains_key(&(0, 0)) {
                game.world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            }
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            for x in 1..=9 {
                for z in 1..=7 {
                    game.world.set(x, 199, z, stone).unwrap();
                }
            }
            for y in 200..=202 {
                game.world.set(6, y, 4, stone).unwrap();
            }
            game.world.set(4, 202, 4, stone).unwrap();

            // 1. Mob via `move_pushed` and `move_by_lid`.
            let kind = game.res.mob_types().get("minecraft:husk").unwrap().clone();
            let mut husk =
                horizon_client::mobs::Mob::new(40, kind, Vec3::new(5.5, 200.0, 4.5), 0.0);
            husk.no_ai = true;
            husk.no_gravity = true;
            game.mobs.push(husk);
            let mob_idx = 0;
            let mob_handle = MoveWho::Entity(EntityHandle::Mob(mob_idx));
            let push_mob = |game: &mut Game<'_>, pos: Vec3, delta: Vec3, dir: Direction| {
                game.mobs[mob_idx].position = pos;
                let m = &game.mobs[mob_idx];
                game.move_pushed(
                    mob_handle,
                    m.bounds(),
                    [m.position.x, m.position.z],
                    m.max_up_step(&game.motion.attributes),
                    m.on_ground,
                    delta,
                    dir,
                    &mut Vec::new(),
                );
            };

            // Horizontal piston push into stone wall at x = 6.
            game.world.game_time = 10;
            push_mob(
                game,
                Vec3::new(5.5, 200.0, 4.5),
                Vec3::new(0.4, 0.0, 0.0),
                Direction::East,
            );
            assert!(game.mobs[mob_idx].horizontal_collision);
            assert!(!game.mobs[mob_idx].vertical_collision);
            assert!(!game.mobs[mob_idx].vertical_collision_below);

            // Downward piston push onto floor at y = 200.
            game.world.game_time = 11;
            push_mob(
                game,
                Vec3::new(4.5, 200.1, 4.5),
                Vec3::new(0.0, -0.4, 0.0),
                Direction::Down,
            );
            assert!(!game.mobs[mob_idx].horizontal_collision);
            assert!(game.mobs[mob_idx].vertical_collision);
            assert!(game.mobs[mob_idx].vertical_collision_below);
            assert!(game.mobs[mob_idx].on_ground);

            // Upward lid push into ceiling at y = 202.
            game.mobs[mob_idx].position = Vec3::new(4.5, 200.0, 4.5);
            let area = Aabb::new(Vec3::new(4.0, 200.0, 4.0), Vec3::new(5.0, 201.0, 5.0));
            game.lid_push(Lid::Box, area, Vec3::new(0.0, 0.4, 0.0));
            assert!(!game.mobs[mob_idx].horizontal_collision);
            assert!(game.mobs[mob_idx].vertical_collision);
            assert!(!game.mobs[mob_idx].vertical_collision_below);
            assert!(!game.mobs[mob_idx].on_ground);

            // `no_physics` clears all three flags in both `move_by_lid` and `move_pushed`.
            game.mobs[mob_idx].no_physics = true;
            game.mobs[mob_idx].horizontal_collision = true;
            game.mobs[mob_idx].vertical_collision = true;
            game.mobs[mob_idx].vertical_collision_below = true;
            game.lid_push(Lid::Box, area, Vec3::new(0.0, 0.25, 0.0));
            assert!(!game.mobs[mob_idx].horizontal_collision);
            assert!(!game.mobs[mob_idx].vertical_collision);
            assert!(!game.mobs[mob_idx].vertical_collision_below);

            game.world.game_time = 12;
            game.mobs[mob_idx].horizontal_collision = true;
            game.mobs[mob_idx].vertical_collision = true;
            game.mobs[mob_idx].vertical_collision_below = true;
            push_mob(
                game,
                Vec3::new(5.5, 200.0, 4.5),
                Vec3::new(0.4, 0.0, 0.0),
                Direction::East,
            );
            assert!(!game.mobs[mob_idx].horizontal_collision);
            assert!(!game.mobs[mob_idx].vertical_collision);
            assert!(!game.mobs[mob_idx].vertical_collision_below);

            // 2. Guest via `move_pushed` and `lid_push`.
            let conn = 13u32;
            let place_guest = |game: &mut Game<'_>, pos: [f64; 3], on_ground: bool| {
                game.lan.as_mut().unwrap().hub.update_guest(conn, |g| {
                    g.position = pos;
                    g.first_good = pos;
                    g.on_ground = on_ground;
                    g.loaded = true;
                    g.load_timeout = 0;
                    g.game_mode = 0;
                });
            };

            // Downward piston push onto floor sets vertical_collision + vertical_collision_below + on_ground.
            game.world.game_time = 13;
            place_guest(game, [4.5, 200.1, 4.5], false);
            let steps = game.push_step_heights();
            let body = game
                .push_body(MoveWho::Guest(conn), None, &steps, true)
                .unwrap();
            game.move_pushed(
                MoveWho::Guest(conn),
                body.bounds,
                [body.position.x, body.position.z],
                body.step_height,
                body.on_ground,
                Vec3::new(0.0, -0.4, 0.0),
                Direction::Down,
                &mut Vec::new(),
            );
            let g = game.lan.as_ref().unwrap().hub.guest(conn).unwrap();
            assert!(!g.horizontal_collision);
            assert!(g.vertical_collision);
            assert!(g.vertical_collision_below);
            assert!(g.on_ground);

            // Horizontal piston push into wall sets horizontal_collision and preserves vertical_collision*.
            game.world.game_time = 14;
            place_guest(game, [5.5, 200.0, 4.5], true);
            let steps = game.push_step_heights();
            let body = game
                .push_body(MoveWho::Guest(conn), None, &steps, true)
                .unwrap();
            game.move_pushed(
                MoveWho::Guest(conn),
                body.bounds,
                [body.position.x, body.position.z],
                body.step_height,
                body.on_ground,
                Vec3::new(0.4, 0.0, 0.0),
                Direction::East,
                &mut Vec::new(),
            );
            let g = game.lan.as_ref().unwrap().hub.guest(conn).unwrap();
            assert!(g.horizontal_collision);
            assert!(g.vertical_collision);
            assert!(g.vertical_collision_below);
            assert!(g.on_ground);

            // Upward lid push into ceiling sets vertical_collision without vertical_collision_below.
            place_guest(game, [4.5, 200.0, 4.5], true);
            game.lid_push(Lid::Box, area, Vec3::new(0.0, 0.5, 0.0));
            let g = game.lan.as_ref().unwrap().hub.guest(conn).unwrap();
            assert!(!g.horizontal_collision);
            assert!(g.vertical_collision);
            assert!(!g.vertical_collision_below);
            assert!(!g.on_ground);

            // 3. Local `Player` via `move_pushed`.
            if game.player.is_none() {
                game.player = Some(
                    horizon_client::motion::PlayerMotion::new(
                        game.motion,
                        Vec3::new(5.5, 200.0, 4.5),
                    )
                    .unwrap(),
                );
            }
            let player = game.player.as_mut().unwrap();
            player.position = Vec3::new(5.5, 200.0, 4.5);
            player.ground.on_ground = true;
            player.collision = Default::default();
            game.world.game_time = 15;
            let steps = game.push_step_heights();
            let body = game.push_body(MoveWho::Player, None, &steps, true).unwrap();
            game.move_pushed(
                MoveWho::Player,
                body.bounds,
                [body.position.x, body.position.z],
                body.step_height,
                body.on_ground,
                Vec3::new(0.4, 0.0, 0.0),
                Direction::East,
                &mut Vec::new(),
            );
            let player = game.player.as_ref().unwrap();
            assert!(player.collision.horizontal);
            assert!(!player.collision.vertical);
            assert!(!player.collision.below);
        });
    }
}

#[cfg(test)]
mod idle_pass_tests {
    use super::h255_mob_piston_ground_tests::with_game;

    /// What the moving pistons and the blocks of a piston's row look like after each of 14 ticks of a piston that
    /// is powered on tick 2 and unpowered on tick 8, with the level pass of `tick_moving_pistons` skipped while no
    /// piston moves (`full` false) or always built (`full` true). Each run has a thread of its own, so its game
    /// directory is its own.
    fn run(full: bool) -> Vec<String> {
        std::thread::spawn(move || {
            let mut seen = Vec::new();
            with_game(|game| {
                for cmd in [
                    "gamerule spawn_mobs false",
                    "gamerule random_tick_speed 0",
                    "gamerule advance_time false",
                    "setblock 3 201 4 piston[facing=east]",
                    "setblock 4 201 4 stone",
                ] {
                    assert!(game.run_command(cmd), "{cmd}");
                }
                for tick in 0..14 {
                    match tick {
                        2 => assert!(game.run_command("setblock 3 201 5 redstone_block")),
                        8 => assert!(game.run_command("setblock 3 201 5 air")),
                        _ => {}
                    }
                    game.world.game_time += 1;
                    game.update_chunk_tickets();
                    game.tick_blocks().unwrap();
                    if full {
                        game.tick_moving_pistons_full().unwrap();
                    } else {
                        game.tick_moving_pistons().unwrap();
                    }
                    let moving: Vec<_> = game
                        .block_ticks
                        .moving_pistons
                        .iter()
                        .map(|(p, m)| (p.x, p.y, p.z, m.progress.to_bits()))
                        .collect();
                    let row: Vec<_> = (3..=6).map(|x| game.world.block(x, 201, 4)).collect();
                    seen.push(format!("moving {moving:?} row {row:?}"));
                }
            });
            seen
        })
        .join()
        .unwrap()
    }

    #[test]
    #[ignore = "daily"]
    fn a_level_pass_skipped_for_idle_pistons_leaves_what_the_full_pass_leaves() {
        let skipped = run(false);
        assert_eq!(skipped, run(true));
        assert!(skipped[0].contains("moving []"), "{}", skipped[0]);
        assert!(
            skipped.iter().any(|tick| tick.contains("moving [(")),
            "the piston moved"
        );
    }
}

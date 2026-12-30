//! Typed level ray clipping (`LevelRef::clip_typed`) with entity-aware collision contexts.
use super::{Game, commands::Target, perspective};
use horizon_client::{
    collisions::{PowderSnowSubject, SceneCollisions},
    motion::{FluidClip, FluidRayProvider, clip_world_with_fluids},
};
use horizon_core::{
    geometry::{Direction, TraversalError, Vec3, VoxelShape},
    position::BlockPos,
};
use horizon_world::{
    collision_context::{
        CollisionContext as WorldCollisionContext, CollisionEntity, CollisionItem,
        EntityContextKind,
    },
    entity_obstruction::EntityIdentity,
    fluid::FluidState,
    registry::BlockStateId,
    world_ray::{RayBlockMode, RayError, RayFluidMode, RayResult, RayWorld},
};
use mod_api::{
    BlockFace, ClipBlock, ClipError, ClipFluid, ClipHit, ClipOutcome,
    CollisionContext as ApiCollisionContext, LevelRef,
};

#[derive(Debug)]
enum ClipRayError {
    Unloaded([i32; 3]),
    Shape,
}

struct LevelFluidClip<'a>(FluidClip<'a>);

impl FluidRayProvider for LevelFluidClip<'_> {
    type Error = ClipRayError;

    fn fluid_state(&mut self, block: BlockStateId) -> Result<FluidState, ClipRayError> {
        self.0.fluid_state(block).map_err(|_| ClipRayError::Shape)
    }

    fn fluid_is_water(&mut self, state: FluidState) -> Result<bool, ClipRayError> {
        self.0
            .fluid_is_water(state)
            .map_err(|_| ClipRayError::Shape)
    }

    fn fluid_shape(
        &mut self,
        state: FluidState,
        pos: BlockPos,
    ) -> Result<VoxelShape, ClipRayError> {
        self.0
            .fluid_shape(state, pos)
            .map_err(|_| ClipRayError::Shape)
    }
}

struct LevelClipRays<'a, 'r> {
    scene: SceneCollisions<'a, 'r>,
    context: WorldCollisionContext<'a>,
    facts: &'a horizon_client::blocks::BlockFacts,
    tables: &'a horizon_client::mesher::MeshTables,
    registry: &'r horizon_world::registry::BlockRegistry,
    anims: Option<&'a horizon_client::block_entity_anim::BlockEntityAnims>,
}

impl RayWorld for LevelClipRays<'_, '_> {
    type Error = ClipRayError;
    type Block = BlockStateId;
    type Fluid = ();

    fn clip_height(&self) -> Option<std::ops::Range<i32>> {
        let shape = &self.scene.world.shape;
        Some(shape.min_y..shape.max_y())
    }

    fn block_state(&mut self, p: BlockPos) -> Result<BlockStateId, ClipRayError> {
        let world = self.scene.world;
        let chunk = world
            .chunks
            .get_chunk(p.x >> 4, p.z >> 4)
            .ok_or(ClipRayError::Unloaded([p.x, p.y, p.z]))?;
        Ok(if world.shape.contains_y(p.y) {
            chunk.block(p.x & 15, p.y, p.z & 15)
        } else {
            world.air
        })
    }

    fn fluid_state(&mut self, _: BlockPos) -> Result<(), ClipRayError> {
        Ok(())
    }

    fn block_shape(
        &mut self,
        state: BlockStateId,
        p: BlockPos,
        mode: RayBlockMode,
    ) -> Result<VoxelShape, ClipRayError> {
        if mode == RayBlockMode::Outline {
            // What its block entity published for a `shapes_from_block_entity` block.
            if self.scene.binding.has_block_entity_shapes(state)
                && let Some(horizon_client::containers::BlockEntity::Mod(entity)) =
                    self.scene.world.block_entities.get(&(p.x, p.y, p.z))
                && let Some(published) = entity.shapes()
            {
                return Ok(published.outline_shape().clone());
            }
            let facts = self.facts.get(state);
            let offset =
                perspective::outline_offset(self.tables, state, p.x, p.z, facts.outline_offset);
            if let Some(declared) = self
                .scene
                .binding
                .cached_shapes()
                .context_outline_shape(state, self.context.entity_kind())
            {
                return Ok(declared.moved(Vec3::new(offset[0], offset[1], offset[2])));
            }
            let name = &*facts.name;
            if matches!(name, "minecraft:light" | "minecraft:scaffolding")
                && self.context.is_holding_item(name)
            {
                return Ok(VoxelShape::block());
            }
            if name.starts_with("minecraft:") && name.ends_with("shulker_box") {
                let progress = self
                    .anims
                    .and_then(|anims| anims.shulkers.get(&[p.x, p.y, p.z]))
                    .map_or(0.0, |s| s.progress);
                let facing = self
                    .registry
                    .state(state)
                    .and_then(|s| s.properties.get("facing").map(String::as_str))
                    .unwrap_or("up");
                let d: [i32; 3] = match facing {
                    "down" => [0, -1, 0],
                    "north" => [0, 0, -1],
                    "south" => [0, 0, 1],
                    "west" => [-1, 0, 0],
                    "east" => [1, 0, 0],
                    _ => [0, 1, 0],
                };
                let mut b = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
                for a in 0..3 {
                    match d[a] {
                        1 => b[a + 3] += 0.5 * f64::from(progress),
                        -1 => b[a] -= 0.5 * f64::from(progress),
                        _ => {}
                    }
                }
                return perspective::ray_shape_from_boxes(&[b]).map_err(|_| ClipRayError::Shape);
            }
            let shape = perspective::ray_shape_from_boxes(&facts.outline)
                .map_err(|_| ClipRayError::Shape)?;
            return Ok(shape.moved(Vec3::new(offset[0], offset[1], offset[2])));
        }
        if mode == RayBlockMode::Visual {
            match horizon_client::mobs::visual_shape(self.facts, state) {
                horizon_client::mobs::VisualShape::Empty => return Ok(VoxelShape::empty()),
                horizon_client::mobs::VisualShape::Block => return Ok(VoxelShape::block()),
                horizon_client::mobs::VisualShape::Outline(boxes) => {
                    let facts = self.facts.get(state);
                    let shape = perspective::ray_shape_from_boxes(boxes)
                        .map_err(|_| ClipRayError::Shape)?;
                    let offset = perspective::outline_offset(
                        self.tables,
                        state,
                        p.x,
                        p.z,
                        facts.outline_offset,
                    );
                    return Ok(shape.moved(Vec3::new(offset[0], offset[1], offset[2])));
                }
                horizon_client::mobs::VisualShape::Collision => {}
            }
        }
        let binding = self.scene.binding;
        binding
            .collision_shape_with_context(&mut self.scene, state, p, &self.context)
            .map_err(|_| ClipRayError::Shape)
    }

    fn interaction_shape(
        &mut self,
        state: BlockStateId,
        _: BlockPos,
    ) -> Result<VoxelShape, ClipRayError> {
        perspective::ray_interaction_shape(self.registry, state).map_err(|_| ClipRayError::Shape)
    }

    fn fluid_is_source(&mut self, _: ()) -> Result<bool, ClipRayError> {
        Ok(false)
    }

    fn fluid_is_empty(&mut self, _: ()) -> Result<bool, ClipRayError> {
        Ok(true)
    }

    fn fluid_is_water(&mut self, _: ()) -> Result<bool, ClipRayError> {
        Ok(false)
    }

    fn fluid_shape(&mut self, _: (), _: BlockPos) -> Result<VoxelShape, ClipRayError> {
        Ok(VoxelShape::empty())
    }
}

fn direction_face(direction: Direction) -> BlockFace {
    match direction {
        Direction::Down => BlockFace::Down,
        Direction::Up => BlockFace::Up,
        Direction::North => BlockFace::North,
        Direction::South => BlockFace::South,
        Direction::West => BlockFace::West,
        Direction::East => BlockFace::East,
    }
}

pub(super) type ClipContext<'a> = (WorldCollisionContext<'a>, Option<PowderSnowSubject<'a>>);

fn clip_outcome(
    result: Result<RayResult, RayError<ClipRayError>>,
) -> Result<ClipOutcome, ClipError> {
    let result = match result {
        Ok(result) => result,
        Err(RayError::Traversal(TraversalError::NonFinite)) => return Err(ClipError::NonFiniteRay),
        Err(RayError::World(ClipRayError::Unloaded(at))) => {
            return Ok(ClipOutcome::Unloaded { at });
        }
        Err(RayError::World(ClipRayError::Shape) | RayError::Traversal(_)) => {
            return Err(ClipError::EvaluationFailed);
        }
    };
    if result.miss {
        return Ok(ClipOutcome::Miss);
    }
    let h = result.hit;
    Ok(ClipOutcome::Hit(ClipHit {
        miss: false,
        block: [h.block.x, h.block.y, h.block.z],
        face: direction_face(h.direction),
        location: [h.location.x, h.location.y, h.location.z],
        inside: h.inside,
        world_border: false,
    }))
}

impl Game<'_> {
    /// Clip a ray against collider, outline or visual shapes and optional fluids, in the world
    /// `native_level_view_world` reads, under `context`.
    pub(super) fn level_clip_typed(
        &self,
        level: LevelRef,
        from: [f64; 3],
        to: [f64; 3],
        blocks: ClipBlock,
        fluids: ClipFluid,
        context: ApiCollisionContext,
    ) -> Result<ClipOutcome, ClipError> {
        self.clip_with_context(
            level,
            from,
            to,
            blocks,
            fluids,
            self.native_clip_collision_context(context)?,
        )
    }

    pub(super) fn clip_with_context(
        &self,
        level: LevelRef,
        from: [f64; 3],
        to: [f64; 3],
        blocks: ClipBlock,
        fluids: ClipFluid,
        (context, subject): ClipContext<'_>,
    ) -> Result<ClipOutcome, ClipError> {
        let world = self
            .native_level_view_world(level)
            .ok_or(ClipError::StaleLevel)?;
        if !from.iter().all(|v| v.is_finite()) || !to.iter().all(|v| v.is_finite()) {
            return Err(ClipError::NonFiniteRay);
        }
        let anims = if self.dim.key() == level.dimension() {
            Some(&self.be_anims)
        } else if self.is_logical_server() {
            self.levels
                .parked_dims()
                .into_iter()
                .find(|dim| dim.key() == level.dimension())
                .and_then(|dim| self.levels.parked_anims(dim))
        } else {
            None
        };
        let mut rays = LevelClipRays {
            scene: SceneCollisions {
                world,
                binding: self.collision,
                subject,
            },
            context,
            facts: self.res.facts(),
            tables: &self.pack.context.tables,
            registry: &self.pack.assets.registry,
            anims,
        };
        let mode = match blocks {
            ClipBlock::Collider => RayBlockMode::Collider,
            ClipBlock::Outline => RayBlockMode::Outline,
            ClipBlock::Visual => RayBlockMode::Visual,
            _ => return Err(ClipError::EvaluationFailed),
        };
        let fluid = match fluids {
            ClipFluid::None => RayFluidMode::None,
            ClipFluid::SourceOnly => RayFluidMode::SourceOnly,
            ClipFluid::Any => RayFluidMode::Any,
            ClipFluid::Water => RayFluidMode::Water,
            _ => return Err(ClipError::EvaluationFailed),
        };
        // No distance cap: horizontal travel ends at the first missing column
        // and clip_height skips vertical runs of guaranteed air.
        clip_outcome(clip_world_with_fluids(
            &mut rays,
            Vec3::new(from[0], from[1], from[2]),
            Vec3::new(to[0], to[1], to[2]),
            mode,
            fluid,
            usize::MAX,
            || {
                let fluid_resources = &self.res.motion().fluids;
                LevelFluidClip(FluidClip {
                    world,
                    fluids: fluid_resources.states(),
                    water_tag: if fluid == RayFluidMode::Water {
                        self.native_tag_items()
                            .and_then(|items| items.fluid_tags.get("minecraft:water"))
                    } else {
                        None
                    },
                    shapes: &fluid_resources.shapes,
                })
            },
        ))
    }

    fn native_clip_collision_context(
        &self,
        context: ApiCollisionContext,
    ) -> Result<ClipContext<'_>, ClipError> {
        let empty = (WorldCollisionContext::empty(false), None);
        let entity = match context {
            ApiCollisionContext::Empty => return Ok(empty),
            ApiCollisionContext::Entity(entity) => entity,
            _ => return Err(ClipError::EvaluationFailed),
        };
        let Some(target) = self.native_entity_read_target(entity) else {
            return Ok(empty);
        };
        Ok(self
            .entity_collision_context(entity, target)
            .unwrap_or(empty))
    }

    /// Capture `CollisionContext.of(entity)` once per query. Clips fall back to an
    /// empty context for an unavailable entity. A fit check refuses that entity.
    pub(super) fn entity_collision_context(
        &self,
        entity: mod_api::EntityRef,
        target: Target,
    ) -> Option<ClipContext<'_>> {
        let loop_context = self.loop_context.as_ref();
        let hook = crate::motion::powder_snow_walkable;
        let network_id = entity.id();
        if let Target::Mob(id) = target {
            let mob = self.mob_by_id(id).filter(|m| !m.removed)?;
            let (context, subject) = mob.clip_context();
            return Some((
                context,
                Some(subject.with_walkable(loop_context, network_id, hook)),
            ));
        }
        let [_, y, _] = self.entity_position(entity)?;
        let descending = self.entity_is_shift_key_down(entity).unwrap_or(false);
        let identity = EntityIdentity(u64::from(entity.id()));
        let (kind, main_hand, subject) = match target {
            Target::Player => {
                let main_hand = self.held().map_or(CollisionItem::EMPTY, |s| CollisionItem {
                    item: &s.item,
                    count: i32::try_from(s.count).unwrap_or(i32::MAX),
                });
                let subject = self.player.as_ref().map(|p| {
                    p.powder_snow_subject()
                        .with_walkable(loop_context, network_id, hook)
                });
                (EntityContextKind::Player, Some(main_hand), subject)
            }
            Target::Guest(conn) => {
                let guest = self.command_guest(conn);
                let main_hand = guest
                    .and_then(|g| g.inventory.get(g.selected).and_then(|s| s.as_ref()))
                    .map_or(CollisionItem::EMPTY, |s| CollisionItem {
                        item: &s.item,
                        count: i32::try_from(s.count).unwrap_or(i32::MAX),
                    });
                let subject = guest.and_then(|g| g.motion.as_deref()).map(|p| {
                    p.powder_snow_subject()
                        .with_walkable(loop_context, network_id, hook)
                });
                (EntityContextKind::Player, Some(main_hand), subject)
            }
            Target::Stand(id) => {
                if let Some(stand) = self.armor_stands.iter().find(|s| s.id == id) {
                    let main_hand = stand.equipment[horizon_items::equipment::MAINHAND]
                        .as_ref()
                        .map_or(CollisionItem::EMPTY, |s| CollisionItem {
                            item: &s.item,
                            count: i32::try_from(s.count).unwrap_or(i32::MAX),
                        });
                    let subject = stand.powder_snow_subject(loop_context);
                    (EntityContextKind::Living, Some(main_hand), Some(subject))
                } else {
                    (EntityContextKind::Living, Some(CollisionItem::EMPTY), None)
                }
            }
            Target::Dragon(_) => (EntityContextKind::Living, Some(CollisionItem::EMPTY), None),
            Target::Item(id) => {
                let subject = self.dropped.iter().find(|i| i.id == id).map(|i| {
                    PowderSnowSubject {
                        fall_distance: i.fall_distance,
                        ..Default::default()
                    }
                    .with_walkable(loop_context, network_id, hook)
                });
                (EntityContextKind::Item, None, subject)
            }
            Target::Tnt(id) => (
                EntityContextKind::Other,
                None,
                self.tnts
                    .iter()
                    .find(|t| t.id == id)
                    .map(|t| t.powder_snow_subject(loop_context)),
            ),
            Target::Falling(_) => (
                EntityContextKind::Other,
                None,
                Some(PowderSnowSubject {
                    falling_block: true,
                    ..Default::default()
                }),
            ),
            _ => (EntityContextKind::Other, None, None),
        };
        Some((
            WorldCollisionContext::for_entity(
                CollisionEntity {
                    identity,
                    kind,
                    y,
                    descending,
                    main_hand,
                },
                false,
            ),
            subject,
        ))
    }

    pub(super) fn clip_outcome_to_legacy_hit(
        outcome: Result<ClipOutcome, ClipError>,
        from: [f64; 3],
        to: [f64; 3],
    ) -> Option<ClipHit> {
        match outcome {
            Ok(ClipOutcome::Hit(hit)) => Some(hit),
            Ok(ClipOutcome::Miss) => {
                let start = Vec3::new(from[0], from[1], from[2]);
                let end = Vec3::new(to[0], to[1], to[2]);
                Some(ClipHit {
                    miss: true,
                    block: [
                        end.x.floor() as i32,
                        end.y.floor() as i32,
                        end.z.floor() as i32,
                    ],
                    face: direction_face(Direction::approximate_nearest(start.subtract(end))),
                    location: to,
                    inside: false,
                    world_border: false,
                })
            }
            _ => None,
        }
    }
}

#[test]
fn failed_shape_or_traversal_is_not_a_clear_ray() {
    for error in [
        RayError::World(ClipRayError::Shape),
        RayError::Traversal(TraversalError::VisitLimit),
    ] {
        let result = clip_outcome(Err(error));
        assert_eq!(result, Err(ClipError::EvaluationFailed));
        assert_eq!(
            Game::clip_outcome_to_legacy_hit(result, [0.0; 3], [1.0; 3]),
            None
        );
    }
}

#[cfg(test)]
pub(super) fn assert_entity_collision_context_clips(game: &mut Game<'_>, level: LevelRef) {
    let scaffolding = game
        .pack
        .assets
        .registry
        .default_state("minecraft:scaffolding")
        .unwrap();
    let powder_snow = game
        .pack
        .assets
        .registry
        .default_state("minecraft:powder_snow")
        .unwrap();
    let light = game
        .pack
        .assets
        .registry
        .default_state("minecraft:light")
        .unwrap();
    game.world.set(6, 64, 0, scaffolding).unwrap();
    game.world.set(8, 64, 0, powder_snow).unwrap();
    game.world.set(10, 64, 0, light).unwrap();

    super::native_entity_refs::tests::bind_local_player(game, 1, 1);
    let player_ref = game.entity(1).unwrap();
    let player = game.player.as_mut().unwrap();
    player.position = Vec3::new(6.5, 65.0, 0.5);
    player.shift_key_down = false;
    player.leather_boots = false;

    // Scaffolding: the empty context is above every block (`CollisionContext.empty().isAbove`
    // answers its default, true) and hits the top, as a standing player above does; a sneaking
    // player misses.
    let scaff_from = [6.5, 65.5, 0.5];
    let scaff_to = [6.5, 63.5, 0.5];
    let ClipOutcome::Hit(scaff_hit) = level
        .clip_typed(
            game,
            scaff_from,
            scaff_to,
            ClipBlock::Collider,
            ClipFluid::None,
            ApiCollisionContext::Empty,
        )
        .unwrap()
    else {
        panic!("expected scaffolding collider hit for the empty context");
    };
    assert_eq!(scaff_hit.block, [6, 64, 0]);
    assert_eq!(scaff_hit.face, BlockFace::Up);
    let ClipOutcome::Hit(scaff_hit) = level
        .clip_typed(
            game,
            scaff_from,
            scaff_to,
            ClipBlock::Collider,
            ClipFluid::None,
            ApiCollisionContext::Entity(player_ref),
        )
        .unwrap()
    else {
        panic!("expected scaffolding collider hit for player above");
    };
    assert_eq!(scaff_hit.block, [6, 64, 0]);
    assert_eq!(scaff_hit.face, BlockFace::Up);

    game.player.as_mut().unwrap().shift_key_down = true;
    assert_eq!(
        level.clip_typed(
            game,
            scaff_from,
            scaff_to,
            ClipBlock::Collider,
            ClipFluid::None,
            ApiCollisionContext::Entity(player_ref),
        ),
        Ok(ClipOutcome::Miss)
    );
    game.player.as_mut().unwrap().shift_key_down = false;

    // Powder snow: empty context and bare-foot player miss; leather boots above hits.
    let snow_from = [8.5, 65.5, 0.5];
    let snow_to = [8.5, 63.5, 0.5];
    assert_eq!(
        level.clip_typed(
            game,
            snow_from,
            snow_to,
            ClipBlock::Collider,
            ClipFluid::None,
            ApiCollisionContext::Empty,
        ),
        Ok(ClipOutcome::Miss)
    );
    assert_eq!(
        level.clip_typed(
            game,
            snow_from,
            snow_to,
            ClipBlock::Collider,
            ClipFluid::None,
            ApiCollisionContext::Entity(player_ref),
        ),
        Ok(ClipOutcome::Miss)
    );
    game.player.as_mut().unwrap().leather_boots = true;
    let ClipOutcome::Hit(snow_hit) = level
        .clip_typed(
            game,
            snow_from,
            snow_to,
            ClipBlock::Collider,
            ClipFluid::None,
            ApiCollisionContext::Entity(player_ref),
        )
        .unwrap()
    else {
        panic!("expected powder snow hit for player wearing leather boots");
    };
    assert_eq!(snow_hit.block, [8, 64, 0]);
    assert_eq!(snow_hit.face, BlockFace::Up);

    // Light outline: empty context and empty hand miss; holding minecraft:light hits.
    let light_from = [10.5, 65.5, 0.5];
    let light_to = [10.5, 63.5, 0.5];
    assert_eq!(
        level.clip_typed(
            game,
            light_from,
            light_to,
            ClipBlock::Outline,
            ClipFluid::None,
            ApiCollisionContext::Empty,
        ),
        Ok(ClipOutcome::Miss)
    );
    assert_eq!(
        level.clip_typed(
            game,
            light_from,
            light_to,
            ClipBlock::Outline,
            ClipFluid::None,
            ApiCollisionContext::Entity(player_ref),
        ),
        Ok(ClipOutcome::Miss)
    );
    game.inventory[game.selected] = Some(crate::game::ItemStack::new("minecraft:light", 1));
    let ClipOutcome::Hit(light_hit) = level
        .clip_typed(
            game,
            light_from,
            light_to,
            ClipBlock::Outline,
            ClipFluid::None,
            ApiCollisionContext::Entity(player_ref),
        )
        .unwrap()
    else {
        panic!("expected light outline hit while holding minecraft:light");
    };
    assert_eq!(light_hit.block, [10, 64, 0]);
    assert_eq!(light_hit.face, BlockFace::Up);

    // Entity pick uses CollisionContext::Entity(entity): holding minecraft:light hits the placed light block.
    game.player.as_mut().unwrap().position = Vec3::new(10.5, 65.0, 0.5);
    game.pitch = 90.0;
    let pick_light = game
        .entity_pick_with_fluids(player_ref, 4.0, false)
        .expect("pick holding light");
    assert!(!pick_light.miss);
    assert_eq!(pick_light.block, [10, 64, 0]);
    assert_eq!(pick_light.face, BlockFace::Up);
    game.inventory[game.selected] = None;
    let pick_empty_hand = game
        .entity_pick_with_fluids(player_ref, 4.0, false)
        .expect("pick empty hand");
    assert!(pick_empty_hand.miss);

    // Fluid clipping works through level_clip_typed, level_clip, and mob_pick.
    let water = game
        .pack
        .assets
        .registry
        .default_state("minecraft:water")
        .unwrap();
    game.world.set(12, 64, 0, water).unwrap();
    let water_from = [12.5, 65.5, 0.5];
    let water_to = [12.5, 63.5, 0.5];
    let ClipOutcome::Hit(water_hit) = level
        .clip_typed(
            game,
            water_from,
            water_to,
            ClipBlock::Outline,
            ClipFluid::Any,
            ApiCollisionContext::Empty,
        )
        .unwrap()
    else {
        panic!("expected water hit from level_clip_typed");
    };
    assert_eq!(water_hit.block, [12, 64, 0]);
    assert_eq!(water_hit.face, BlockFace::Up);

    let zombie_kind = game
        .res
        .mob_types()
        .get("minecraft:zombie")
        .unwrap()
        .clone();
    let mob = horizon_client::mobs::Mob::new(99, zombie_kind, Vec3::new(12.5, 65.0, 0.5), 0.0);
    let mob_hit = horizon_client::mobs::part_goals::GoalHost::mob_pick(
        game,
        &mob,
        level,
        water_from,
        water_to,
        ClipFluid::Any,
    )
    .expect("mob_pick with fluids");
    assert!(!mob_hit.miss);
    assert_eq!(mob_hit.block, [12, 64, 0]);
    assert_eq!(mob_hit.face, BlockFace::Up);
}

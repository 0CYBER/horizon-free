//! Shape queries for a supplied state without replacing the block in the world.
use super::{Dim, Game, perspective};
use horizon_client::{
    block_entity_anim::BlockEntityAnims, collisions::SceneCollisions, world::World,
};
use horizon_core::{
    geometry::{Aabb, Vec3, VoxelShape},
    position::BlockPos,
};
use horizon_world::{
    block_collision::BlockCollisionRegistry, collision_context::CollisionContext,
    entity_obstruction::shape_meets_box, registry::BlockStateId,
};
use mod_api::{BlockShapeKind, LevelReadError, LevelRef};

pub(super) fn loaded_collision_boxes(
    world: &World,
    collision: &BlockCollisionRegistry,
    pos @ [x, y, z]: [i32; 3],
) -> Option<Vec<[f64; 6]>> {
    world
        .is_loaded_at(x, y, z)
        .then(|| collision_boxes(world, collision, world.block(x, y, z), pos))
}

/// Block-local collision boxes for `state` at `pos` with an empty collision context.
/// Shared by `LevelRef::block_shape` (collision) and `LevelHost::collision_shape`.
pub(super) fn collision_boxes(
    world: &World,
    collision: &BlockCollisionRegistry,
    state: BlockStateId,
    pos: [i32; 3],
) -> Vec<[f64; 6]> {
    let mut scene = SceneCollisions {
        world,
        binding: collision,
        subject: None,
    };
    collision
        .collision_shape_with_context(
            &mut scene,
            state,
            BlockPos::new(pos[0], pos[1], pos[2]),
            &CollisionContext::empty(false),
        )
        .map(|shape| super::native_block_state_reads::voxel_shape_boxes(&shape))
        .unwrap_or_default()
}

impl Game<'_> {
    /// The same outline traversal without allocating a box list.
    pub(super) fn outline_boxes_iter<'s>(
        &'s self,
        world: &'s World,
        state: BlockStateId,
        anims: &horizon_client::block_entity_anim::BlockEntityAnims,
        pos: [i32; 3],
        player_context: bool,
    ) -> impl Iterator<Item = [f64; 6]> + 's {
        // What its block entity published for a `shapes_from_block_entity` block comes first, as
        // built (a box empty on an axis is no box), exactly where it was published: the template's
        // random offset is the declared shape's, not this.
        let published = self
            .published_shapes_in(world, state, pos)
            .map(|p| p.outline_shape());
        let declared = published
            .is_none()
            .then(|| {
                self.collision.cached_shapes().context_outline_shape(
                    state,
                    if player_context {
                        self.outline_context_kind()
                    } else {
                        horizon_world::collision_context::EntityContextKind::Other
                    },
                )
            })
            .flatten();
        let context = (declared.is_none() && published.is_none())
            .then(|| self.context_outline(world, pos, state, player_context, anims))
            .flatten();
        let f = self.res.facts().get(state);
        let o = if published.is_some() {
            [0.0; 3]
        } else {
            perspective::outline_offset(
                &self.pack.context.tables,
                state,
                pos[0],
                pos[2],
                f.outline_offset,
            )
        };
        let base = [
            f64::from(pos[0]) + o[0],
            f64::from(pos[1]) + o[1],
            f64::from(pos[2]) + o[2],
        ];
        let boxes = if published.is_some() || context.is_some() || declared.is_some() {
            &[][..]
        } else {
            &f.outline[..]
        };
        context
            .map(|b| std::array::from_fn(|i| f64::from(pos[i % 3]) + b[i]))
            .into_iter()
            .chain(
                declared
                    .into_iter()
                    .chain(published)
                    .flat_map(|shape| shape.boxes())
                    .map(move |b| {
                        let min = b.min_position();
                        let max = b.max_position();
                        let coords = [min.x, min.y, min.z, max.x, max.y, max.z];
                        std::array::from_fn(|i| base[i % 3] + coords[i])
                    }),
            )
            .chain(
                boxes
                    .iter()
                    .map(move |b| std::array::from_fn(|i| base[i % 3] + b[i])),
            )
    }

    /// The shapes the block entity at `pos` in the active level published for `state`'s block,
    /// when that block takes its shapes from its block entity and it published some.
    pub(in crate::game) fn published_shapes(
        &self,
        state: BlockStateId,
        pos: [i32; 3],
    ) -> Option<&horizon_client::containers::PublishedShapes> {
        self.published_shapes_in(&self.world, state, pos)
    }

    /// [`Self::published_shapes`] in `world`, a parked level's as well.
    pub(in crate::game) fn published_shapes_in<'w>(
        &self,
        world: &'w World,
        state: BlockStateId,
        [x, y, z]: [i32; 3],
    ) -> Option<&'w horizon_client::containers::PublishedShapes> {
        // A ghost has no block entity: the one at its position is the server's block's.
        if !self.collision.has_block_entity_shapes(state)
            || world.targeted_ghost_at([x, y, z]) == Some(state)
        {
            return None;
        }
        match world.block_entities.get(&(x, y, z))? {
            horizon_client::containers::BlockEntity::Mod(entity) => entity.shapes(),
            _ => None,
        }
    }

    pub(super) fn state_shape_boxes(
        &self,
        world: &World,
        anims: &BlockEntityAnims,
        state: BlockStateId,
        pos: [i32; 3],
        kind: BlockShapeKind,
    ) -> Vec<[f64; 6]> {
        match kind {
            BlockShapeKind::Outline => self
                .outline_boxes_iter(world, state, anims, pos, false)
                .map(|bounds| std::array::from_fn(|i| bounds[i] - f64::from(pos[i % 3])))
                .collect(),
            BlockShapeKind::Collision => collision_boxes(world, self.collision, state, pos),
            BlockShapeKind::Visual => {
                match horizon_client::mobs::visual_shape(self.res.facts(), state) {
                    horizon_client::mobs::VisualShape::Empty => Vec::new(),
                    horizon_client::mobs::VisualShape::Block => {
                        vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]]
                    }
                    // The boxes `getVisualShape` supplies, with the outline
                    // offset: the empty-context query must not pick up an
                    // actual-entity (`Other`) outline override the way the
                    // Outline kind's traversal can.
                    horizon_client::mobs::VisualShape::Outline(boxes) => {
                        let f = self.res.facts().get(state);
                        let o = perspective::outline_offset(
                            &self.pack.context.tables,
                            state,
                            pos[0],
                            pos[2],
                            f.outline_offset,
                        );
                        boxes
                            .iter()
                            .map(|b| {
                                [
                                    b[0] + o[0],
                                    b[1] + o[1],
                                    b[2] + o[2],
                                    b[3] + o[0],
                                    b[4] + o[1],
                                    b[5] + o[2],
                                ]
                            })
                            .collect()
                    }
                    horizon_client::mobs::VisualShape::Collision => {
                        self.state_shape_boxes(world, anims, state, pos, BlockShapeKind::Collision)
                    }
                }
            }
            _ => unreachable!("BlockShapeKind: unhandled variant"),
        }
    }

    /// Whether no building-blocking entity in `level` overlaps `shape`
    /// (`EntityGetter.isUnobstructed(null, shape)`).
    pub(super) fn is_shape_unobstructed(
        &self,
        level: LevelRef,
        shape: &VoxelShape,
    ) -> Result<bool, LevelReadError> {
        if shape.is_empty() {
            return Ok(true);
        }
        let check =
            |bounds: Aabb| shape_meets_box(shape, bounds).map_err(|_| LevelReadError::Unavailable);
        let dim = if level.dimension() == self.dim.key() {
            self.dim
        } else {
            Dim::from_id(level.dimension_id())
        };
        for bounds in self
            .level_building_blocker_boxes(dim)
            .ok_or(LevelReadError::Stale)?
        {
            if check(bounds)? {
                return Ok(false);
            }
        }
        if dim == self.dim
            && let Some(bounds) = self.acting_building_bounds()
            && check(bounds)?
        {
            return Ok(false);
        }
        if self.lan_acting.is_some() {
            for bounds in self.lan_building_boxes.bounds(dim, self.lan.as_ref()) {
                if check(bounds)? {
                    return Ok(false);
                }
            }
        } else if let Some(host) = self.lan.as_ref() {
            for guest in host.hub.guests.simulation_iter() {
                if Dim::from_name(guest.dimension) == dim
                    && guest.blocks_building()
                    && check(guest.bounds())?
                {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    /// `CollisionGetter.isUnobstructed(state, pos, CollisionContext.empty())`:
    /// whether no entity that blocks building overlaps the supplied state's
    /// empty-context collision shape moved to `pos`.
    pub(super) fn level_is_unobstructed(
        &self,
        level: LevelRef,
        pos: [i32; 3],
        state: BlockStateId,
    ) -> Result<bool, LevelReadError> {
        let world = self.native_level_world_result(level)?;
        let mut scene = SceneCollisions {
            world,
            binding: self.collision,
            subject: None,
        };
        let shape = self
            .collision
            .collision_shape_with_context(
                &mut scene,
                state,
                BlockPos::new(pos[0], pos[1], pos[2]),
                &CollisionContext::empty(false),
            )
            .map_err(|_| LevelReadError::Unavailable)?;
        if shape.is_empty() {
            return Ok(true);
        }
        let shape = shape.moved(Vec3::new(
            f64::from(pos[0]),
            f64::from(pos[1]),
            f64::from(pos[2]),
        ));
        self.is_shape_unobstructed(level, &shape)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::api_values::TryIntoApi;
    use crate::game::execution_role::ExecutionRole;
    use horizon_client::entities::ArmorStand;
    use mod_api::WorldEpoch;

    #[test]
    #[ignore = "daily"]
    fn supplied_shape_state_does_not_replace_world_state() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            let level = game.level("minecraft:overworld").unwrap();
            let pos = [0, 64, 0];
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            let slab = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone_slab")
                .unwrap();
            let before = game.world.block(pos[0], pos[1], pos[2]);
            assert_ne!(before, stone);
            for kind in [BlockShapeKind::Outline, BlockShapeKind::Collision] {
                assert_eq!(
                    level.block_shape(game, stone.try_into_api().unwrap(), pos, kind),
                    Some(vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]])
                );
                assert_eq!(
                    level.block_shape(game, slab.try_into_api().unwrap(), pos, kind),
                    Some(vec![[0.0, 0.0, 0.0, 1.0, 0.5, 1.0]])
                );
                assert_eq!(
                    level.block_shape(game, before.try_into_api().unwrap(), pos, kind),
                    Some(Vec::new())
                );
            }
            assert_eq!(game.world.block(pos[0], pos[1], pos[2]), before);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn is_unobstructed_tests_the_supplied_states_shape_against_building_entities() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            let overworld = game.level("minecraft:overworld").unwrap();
            let registry = &game.pack.assets.registry;
            let stone = registry
                .default_state("minecraft:stone")
                .unwrap()
                .try_into_api()
                .unwrap();
            let slab = registry
                .default_state("minecraft:stone_slab")
                .unwrap()
                .try_into_api()
                .unwrap();
            let air = registry
                .default_state("minecraft:air")
                .unwrap()
                .try_into_api()
                .unwrap();
            let pos = [4, 64, 4];

            // An armor stand standing at y = 64.6 overlaps a full block at y = 64,
            // does not overlap a lower slab (top at 64.5), and never blocks air.
            game.armor_stands
                .push(ArmorStand::new(101, Vec3::new(4.5, 64.6, 4.5), 0.0));
            assert_eq!(overworld.is_unobstructed(game, pos, stone), Ok(false));
            assert_eq!(overworld.is_unobstructed(game, pos, slab), Ok(true));
            assert_eq!(overworld.is_unobstructed(game, pos, air), Ok(true));
            assert_eq!(
                overworld.is_unobstructed(game, [10, 64, 10], stone),
                Ok(true)
            );

            // Moving its feet inside the lower slab blocks the slab too.
            game.armor_stands.get_mut(0).unwrap().position.y = 64.25;
            assert_eq!(overworld.is_unobstructed(game, pos, slab), Ok(false));

            // A marker armor stand does not block building.
            game.armor_stands.get_mut(0).unwrap().marker = true;
            assert_eq!(overworld.is_unobstructed(game, pos, stone), Ok(true));
            game.armor_stands.get_mut(0).unwrap().marker = false;

            // The body is still in its list, but a pending discard hides it even
            // when the level is parked. Aborting must bring the obstruction back.
            let stand = game.entity(101).unwrap();
            let seal = game.transaction_open();
            assert!(stand.discard(game));
            assert_eq!(overworld.is_unobstructed(game, pos, stone), Ok(true));
            assert_eq!(game.enter_command_level(Dim::Nether), Some(Dim::Overworld));
            assert_eq!(overworld.is_unobstructed(game, pos, stone), Ok(true));
            assert_eq!(game.enter_command_level(Dim::Overworld), Some(Dim::Nether));
            game.transaction_close(&seal, false);
            assert_eq!(overworld.is_unobstructed(game, pos, stone), Ok(false));

            // Parking the Overworld by entering the Nether still sees the stand in Overworld.
            assert!(game.enter_command_level(Dim::Nether).is_some());
            assert_eq!(overworld.is_unobstructed(game, pos, stone), Ok(false));
            assert_eq!(overworld.is_unobstructed(game, pos, air), Ok(true));

            // A stale handle returns Err(Stale).
            let stale = LevelRef::new(
                WorldEpoch::new(overworld.epoch().get() + 1),
                overworld.dimension(),
            );
            assert_eq!(
                stale.is_unobstructed(game, pos, stone),
                Err(LevelReadError::Stale)
            );

            // On a client, returns Err(Unavailable).
            game.options.execution_role = ExecutionRole::Client;
            assert_eq!(
                overworld.is_unobstructed(game, pos, stone),
                Err(LevelReadError::Unavailable)
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn is_unobstructed_counts_a_dead_guest_until_its_body_is_removed() {
        use horizon_client::lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig};
        use horizon_protocol::packets::configuration::ClientInformation;
        use std::sync::{Arc, atomic::AtomicI32, mpsc};

        crate::game::native_entity_refs::tests::with_game(|game| {
            let overworld = game.level("minecraft:overworld").unwrap();
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap()
                .try_into_api()
                .unwrap();
            let net = NetConfig {
                announce: false,
                ..NetConfig::lan(0, "is-unobstructed-test".into(), 2)
            };
            game.lan_host(
                crate::game::lan::LanSettings {
                    port: 0,
                    guest_commands: false,
                    force_game_mode: false,
                },
                net,
                HubConfig {
                    default_game_mode: 0,
                    guest_commands: false,
                    force_game_mode: false,
                    hardcore: false,
                    view_distance: 2,
                    simulation_distance: 2,
                    dimension: Dim::Overworld.id().into(),
                    allow_flight: false,
                    seed: 0,
                    max_players: 2,
                    integrated: false,
                    levels: Default::default(),
                    level_seeds: Default::default(),
                },
            )
            .unwrap();
            for (conn, name, x) in [(2, "Body", 6.5), (3, "Builder", 12.5)] {
                let (tx, _rx) = mpsc::channel();
                let mut guest = Guest::new(
                    Joined {
                        conn,
                        uuid: u128::from(conn),
                        name: name.into(),
                        properties: Vec::new(),
                        info: ClientInformation::new(2),
                        brand: "test".into(),
                        sender: PlayerSender::new(tx, Arc::default()),
                        latency: Arc::new(AtomicI32::new(0)),
                        address: "127.0.0.1:25565".parse().unwrap(),
                        expected: false,
                    },
                    conn as i32,
                    [x, 64.0, 6.5],
                    0,
                );
                guest.placed = true;
                guest.loaded = true;
                game.lan.as_mut().unwrap().hub.guests.push(guest);
            }
            for (tick, clear) in [(0, false), (19, false), (20, true)] {
                game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                    g.dead = true;
                    g.health = 0.0;
                    g.death_time = tick;
                });
                let query = |g: &Game<'_>| overworld.is_unobstructed(g, [6, 64, 6], stone);
                assert_eq!(query(game), Ok(clear));
                game.as_guest(2, |g| {
                    assert_eq!(query(g), Ok(clear));
                    g.as_guest(3, |nested| assert_eq!(query(nested), Ok(clear)))
                        .unwrap();
                })
                .unwrap();
            }
        });
    }
}

//! `LevelRef::portal_destination` and `LevelRef::find_or_create_portal_exit`:
//! loaded-state portal destination queries and optional nether exit creation
//! for non-player entities.

use super::super::{Dim, Game, end::GatewayJob};
use super::{ExitSearch, Plan, PortalSide, end_portal_angles};
use horizon_client::containers::BlockEntity;
use horizon_core::{geometry::Vec3, position::BlockPos};
use horizon_world::level::portal_travel::FoundRectangle;
use mod_api::{
    EndGatewayTarget, LevelRef, PortalAngle, PortalError, PortalExit, PortalRotation, PortalShape,
};

enum QueryOutcome {
    Ready(PortalExit),
    NeedCreate(Plan),
}

fn validate_size([w, h]: [f64; 2]) -> std::result::Result<(f32, f32), PortalError> {
    let ok = |v: f64| v.is_finite() && v >= 0.0 && v <= f64::from(f32::MAX);
    if !ok(w) || !ok(h) {
        return Err(PortalError::InvalidSize);
    }
    Ok((w as f32, h as f32))
}

impl Game<'_> {
    /// `LevelRef::portal_destination`: where a non-player entity of box `size`,
    /// centred in `portal_pos`, arrives. Reads loaded state only; changes nothing.
    pub(in crate::game) fn level_portal_destination(
        &self,
        level: LevelRef,
        portal_pos: [i32; 3],
        size: [f64; 2],
    ) -> std::result::Result<PortalExit, PortalError> {
        match self.query_portal_destination(level, portal_pos, size)? {
            QueryOutcome::Ready(exit) => Ok(exit),
            QueryOutcome::NeedCreate(_) => Err(PortalError::NoExit),
        }
    }

    /// `LevelRef::find_or_create_portal_exit`: like [`Self::level_portal_destination`],
    /// and builds a nether exit portal via `PortalForcer.createPortal` when none stands.
    pub(in crate::game) fn level_find_or_create_portal_exit(
        &mut self,
        level: LevelRef,
        portal_pos: [i32; 3],
        size: [f64; 2],
    ) -> std::result::Result<PortalExit, PortalError> {
        if !self.is_logical_server() {
            return Err(PortalError::Unavailable);
        }
        if !self.transactions.is_empty() {
            return Err(PortalError::InTransaction);
        }
        let plan = match self.query_portal_destination(level, portal_pos, size)? {
            QueryOutcome::Ready(exit) => return Ok(exit),
            QueryOutcome::NeedCreate(plan) => plan,
        };
        let Some(exit) = self.create_exit_portal(&plan) else {
            return Err(PortalError::NoExit);
        };
        let target = self
            .portal_side(plan.dim)
            .ok_or(PortalError::ChunksNotLoaded)?;
        self.nether_portal_exit(level.epoch(), &target, &plan, exit)
    }

    /// `LevelRef::end_gateway_target`: the same first target as travel uses,
    /// without asking for the source or destination to stay loaded.
    pub(in crate::game) fn level_end_gateway_target(
        &self,
        level: LevelRef,
        gateway: [i32; 3],
    ) -> std::result::Result<EndGatewayTarget, PortalError> {
        if !self.is_logical_server() {
            return Err(PortalError::Unavailable);
        }
        let (source, state) = self.portal_source(level, gateway)?;
        if &*self.res.facts().get(state).name != "minecraft:end_gateway" {
            return Err(PortalError::NotAPortal);
        }
        let (job, at) = GatewayJob::plan(source.dim, source.world, gateway);
        let pos = [at.x, at.y, at.z];
        match job {
            GatewayJob::Known { exact: true, .. } => Ok(EndGatewayTarget::Exact(pos)),
            GatewayJob::Known { exact: false, .. } => Ok(EndGatewayTarget::NearExit(pos)),
            GatewayJob::Find { .. } => Ok(EndGatewayTarget::SearchStart(pos)),
            GatewayJob::NoDestination => Err(PortalError::NoExit),
        }
    }

    fn portal_source(
        &self,
        level: LevelRef,
        portal_pos: [i32; 3],
    ) -> std::result::Result<(PortalSide<'_>, horizon_world::registry::BlockStateId), PortalError>
    {
        if self.native_level_world(level).is_none() {
            return Err(PortalError::LevelMissing);
        }
        let source_dim = Dim::from_id(level.dimension_id());
        let source = self
            .portal_side(source_dim)
            .ok_or(PortalError::LevelMissing)?;
        if !source
            .world
            .chunks
            .contains_key(&(portal_pos[0] >> 4, portal_pos[2] >> 4))
        {
            return Err(PortalError::ChunksNotLoaded);
        }
        let state = source
            .world
            .block(portal_pos[0], portal_pos[1], portal_pos[2]);
        Ok((source, state))
    }

    fn query_portal_destination(
        &self,
        level: LevelRef,
        portal_pos: [i32; 3],
        size: [f64; 2],
    ) -> std::result::Result<QueryOutcome, PortalError> {
        if !self.is_logical_server() {
            return Err(PortalError::Unavailable);
        }
        let (width, height) = validate_size(size)?;
        let (source, state) = self.portal_source(level, portal_pos)?;
        let source_dim = source.dim;
        if self.res.behaviours().portal_axis(state).is_some() {
            let entry = BlockPos::new(portal_pos[0], portal_pos[1], portal_pos[2]);
            let at = Vec3::new(
                f64::from(entry.x) + 0.5,
                f64::from(entry.y),
                f64::from(entry.z) + 0.5,
            );
            let target_dim = if source_dim == Dim::Nether {
                Dim::Overworld
            } else {
                Dim::Nether
            };
            if !self.may_enter(target_dim) {
                return Err(PortalError::EnteringNotAllowed);
            }
            let plan = self.portal_plan_in(&source, entry, at, width, height, false, true)?;
            let target = self
                .portal_side(target_dim)
                .ok_or(PortalError::ChunksNotLoaded)?;
            return match self.search_exit_portal_in(&target, &plan, false)? {
                ExitSearch::Found(_, exit) => Ok(QueryOutcome::Ready(self.nether_portal_exit(
                    level.epoch(),
                    &target,
                    &plan,
                    exit,
                )?)),
                ExitSearch::NoPortal => Ok(QueryOutcome::NeedCreate(plan)),
                ExitSearch::Unloaded(..) => Err(PortalError::ChunksNotLoaded),
            };
        }
        if self.is_end_portal(state) {
            return Ok(QueryOutcome::Ready(
                self.end_portal_destination(level.epoch(), source_dim)?,
            ));
        }
        if &*self.res.facts().get(state).name == "minecraft:end_gateway" {
            return Ok(QueryOutcome::Ready(
                self.end_gateway_destination(level, &source, portal_pos)?,
            ));
        }
        Err(PortalError::NotAPortal)
    }

    fn nether_portal_exit(
        &self,
        epoch: mod_api::WorldEpoch,
        target: &PortalSide<'_>,
        plan: &Plan,
        exit: FoundRectangle,
    ) -> std::result::Result<PortalExit, PortalError> {
        let (at, yaw_turn, exit_x_axis) = self.arrival_in(target, plan, exit, true)?;
        let shape = PortalShape::from(mod_api::__private::built::PortalShape {
            x_axis: exit_x_axis,
            bottom_left: [exit.min_corner.x, exit.min_corner.y, exit.min_corner.z],
            width: exit.axis1_size,
            height: exit.axis2_size,
        });
        let target_ref = self.level_ref(epoch, target.dim.key());
        Ok(PortalExit::new(
            target_ref,
            [at.x, at.y, at.z],
            PortalRotation::new(PortalAngle::Turn(yaw_turn), PortalAngle::Turn(0.0)),
            Some(shape),
        ))
    }

    fn end_portal_destination(
        &self,
        epoch: mod_api::WorldEpoch,
        source_dim: Dim,
    ) -> std::result::Result<PortalExit, PortalError> {
        let end_entry = source_dim != Dim::End;
        let target_dim = if end_entry {
            Dim::End
        } else {
            Dim::from_id(self.level.spawn_dimension())
        };
        if !self.may_enter(target_dim) {
            return Err(PortalError::EnteringNotAllowed);
        }
        let target = self
            .portal_side(target_dim)
            .ok_or(PortalError::ChunksNotLoaded)?;
        let pos = if end_entry {
            let [ex, ey, ez] = super::super::end::END_SPAWN;
            if !target.world.chunks.contains_key(&(ex >> 4, ez >> 4)) {
                return Err(PortalError::ChunksNotLoaded);
            }
            [f64::from(ex) + 0.5, f64::from(ey), f64::from(ez) + 0.5]
        } else {
            let spawn = self.level.world_spawn.unwrap_or_else(|| {
                self.spawn.map_or([0, 64, 0], |s| {
                    [s.x.floor() as i32, s.y.floor() as i32, s.z.floor() as i32]
                })
            });
            if !target
                .world
                .chunks
                .contains_key(&(spawn[0] >> 4, spawn[2] >> 4))
            {
                return Err(PortalError::ChunksNotLoaded);
            }
            let y = self.motion_top_in(target_dim, target.world, spawn[0], spawn[2]);
            [
                f64::from(spawn[0]) + 0.5,
                f64::from(y),
                f64::from(spawn[2]) + 0.5,
            ]
        };
        let rotation = end_portal_angles(end_entry, self.level.world_spawn_angle);
        let target_ref = self.level_ref(epoch, target_dim.key());
        Ok(PortalExit::new(target_ref, pos, rotation, None))
    }

    fn end_gateway_destination(
        &self,
        level: LevelRef,
        source: &PortalSide<'_>,
        portal_pos: [i32; 3],
    ) -> std::result::Result<PortalExit, PortalError> {
        let (exit, exact) =
            match source
                .world
                .block_entities
                .get(&(portal_pos[0], portal_pos[1], portal_pos[2]))
            {
                Some(BlockEntity::EndGateway(g)) => match g.exit_portal {
                    Some(exit) => (exit, g.exact_teleport),
                    None => return Err(PortalError::NoExit),
                },
                _ => return Err(PortalError::NoExit),
            };
        let landing = if exact {
            if !source
                .world
                .chunks
                .contains_key(&(exit[0] >> 4, exit[2] >> 4))
            {
                return Err(PortalError::ChunksNotLoaded);
            }
            horizon_client::end_gateway::bottom_center(exit)
        } else {
            let reach = super::super::end::FIND_EXIT_REACH;
            if exit[0].checked_sub(reach).is_none()
                || exit[0].checked_add(reach).is_none()
                || exit[2].checked_sub(reach).is_none()
                || exit[2].checked_add(reach).is_none()
                || exit[1].checked_add(2).is_none()
            {
                return Err(PortalError::ChunksNotLoaded);
            }
            if !super::super::end::chunks_around(exit, reach)
                .all(|c| source.world.chunks.contains_key(&c))
            {
                return Err(PortalError::ChunksNotLoaded);
            }
            let tallest =
                self.tallest_block_in(source.world, [exit[0], exit[1] + 2, exit[2]], reach, false);
            horizon_client::end_gateway::bottom_center([tallest[0], tallest[1] + 1, tallest[2]])
        };
        Ok(PortalExit::new(
            level,
            [landing.x, landing.y, landing.z],
            PortalRotation::new(PortalAngle::Turn(0.0), PortalAngle::Turn(0.0)),
            None,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::game_tests::tests::server_game;
    use horizon_client::{
        chunk::Chunk,
        containers::{BlockEntity, EndGateway},
    };
    use mod_api::{DimensionKey, HostTransaction, WorldEpoch};

    #[test]
    fn validate_size_rejects_invalid_and_allows_large_finite() {
        assert_eq!(validate_size([0.6, 1.8]), Ok((0.6_f32, 1.8_f32)));
        assert_eq!(validate_size([0.0, 0.0]), Ok((0.0_f32, 0.0_f32)));
        assert_eq!(
            validate_size([12.0, 8.0]),
            Ok((12.0_f32, 8.0_f32)),
            "large boxes are allowed"
        );
        assert_eq!(
            validate_size([f64::from(f32::MAX), 1.0]),
            Ok((f32::MAX, 1.0_f32))
        );
        for bad in [
            [f64::NAN, 1.0],
            [1.0, f64::NAN],
            [f64::INFINITY, 1.0],
            [1.0, f64::NEG_INFINITY],
            [-0.1, 1.0],
            [1.0, -1.0],
            [f64::from(f32::MAX) * 2.0, 1.0],
            [1.0, f64::from(f32::MAX) * 2.0],
        ] {
            assert_eq!(validate_size(bad), Err(PortalError::InvalidSize));
        }
    }

    #[test]
    fn end_portal_angles_matches_vanilla() {
        assert_eq!(
            end_portal_angles(true, [30.0, 12.0]),
            PortalRotation::new(PortalAngle::Set(90.0), PortalAngle::Turn(0.0))
        );
        assert_eq!(
            end_portal_angles(false, [30.0, 12.0]),
            PortalRotation::new(PortalAngle::Turn(30.0), PortalAngle::Turn(12.0))
        );
    }

    fn load_chunk_square(game: &mut Game<'_>, cx: i32, cz: i32, radius: i32) {
        for z in cz - radius..=cz + radius {
            for x in cx - radius..=cx + radius {
                if !game.world.chunks.contains_key(&(x, z)) {
                    game.streaming
                        .insert_remote(&mut game.world, Chunk::empty(x, z));
                }
            }
        }
    }

    #[test]
    #[ignore = "daily"]
    fn refusals_and_find_or_create_portal_exit() {
        let mut resources = None;
        let mut game = server_game(&mut resources);
        let overworld = game.level("minecraft:overworld").unwrap();
        let stale = LevelRef::new(
            WorldEpoch::new(overworld.epoch().get() + 1),
            DimensionKey::OVERWORLD,
        );

        load_chunk_square(&mut game, 0, 0, 1);

        // Not a portal on air.
        assert_eq!(
            game.level_portal_destination(overworld, [0, 64, 0], [0.6, 1.8]),
            Err(PortalError::NotAPortal)
        );
        // Stale handle.
        assert_eq!(
            game.level_portal_destination(stale, [0, 64, 0], [0.6, 1.8]),
            Err(PortalError::LevelMissing)
        );
        // Invalid sizes.
        assert_eq!(
            game.level_portal_destination(overworld, [0, 64, 0], [-1.0, 1.8]),
            Err(PortalError::InvalidSize)
        );
        assert_eq!(
            game.level_portal_destination(overworld, [0, 64, 0], [f64::NAN, 1.8]),
            Err(PortalError::InvalidSize)
        );
        // Extreme i32 positions refused as ChunksNotLoaded without overflow.
        for pos in [
            [i32::MAX, 64, 0],
            [i32::MIN, 64, 0],
            [0, 64, i32::MAX],
            [0, 64, i32::MIN],
        ] {
            assert_eq!(
                game.level_portal_destination(overworld, pos, [0.6, 1.8]),
                Err(PortalError::ChunksNotLoaded)
            );
        }

        // Place a 2x3 X-axis nether portal in Overworld at (0..2, 64..67, 0).
        let portal = game
            .pack
            .assets
            .registry
            .default_state("minecraft:nether_portal")
            .unwrap();
        for dx in 0..2 {
            for dy in 0..3 {
                game.world.set(dx, 64 + dy, 0, portal).unwrap();
            }
        }

        // Entering Nether disallowed by game rule.
        assert!(
            game.ui
                .rules
                .set_string("allow_entering_nether_using_portals", "false")
        );
        assert_eq!(
            game.level_portal_destination(overworld, [0, 64, 0], [0.6, 1.8]),
            Err(PortalError::EnteringNotAllowed)
        );
        assert!(
            game.ui
                .rules
                .set_string("allow_entering_nether_using_portals", "true")
        );

        // Nether not open yet -> ChunksNotLoaded.
        assert_eq!(
            game.level_portal_destination(overworld, [0, 64, 0], [0.6, 1.8]),
            Err(PortalError::ChunksNotLoaded)
        );

        // Open Nether, load search radius (2 chunks around 0,0) and a stone floor, park it back.
        game.enter_level(Dim::Nether).unwrap();
        load_chunk_square(&mut game, 0, 0, 2);
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        for x in -4..=4 {
            for z in -4..=4 {
                game.world.set(x, 63, z, stone).unwrap();
            }
        }
        game.enter_level(Dim::Overworld).unwrap();

        // Read finds no exit and builds nothing.
        assert_eq!(
            game.level_portal_destination(overworld, [0, 64, 0], [0.6, 1.8]),
            Err(PortalError::NoExit)
        );

        // Inside a transaction, find_or_create_portal_exit is refused with InTransaction.
        let _: std::result::Result<(), ()> = game.transaction(|game, _| {
            assert_eq!(
                game.level_find_or_create_portal_exit(overworld, [0, 64, 0], [0.6, 1.8]),
                Err(PortalError::InTransaction)
            );
            Err(())
        });

        // A debug world refuses writes: no synthetic rectangle, even for a parked target.
        game.world_debug = true;
        assert_eq!(
            game.level_find_or_create_portal_exit(overworld, [0, 64, 0], [0.6, 1.8]),
            Err(PortalError::NoExit)
        );
        assert_eq!(game.dim, Dim::Overworld);
        game.world_debug = false;

        // Outside a transaction, find_or_create_portal_exit builds one and returns it.
        let created = game
            .level_find_or_create_portal_exit(overworld, [0, 64, 0], [0.6, 1.8])
            .expect("creates exit portal in parked Nether");
        assert_eq!(created.level.dimension(), DimensionKey::NETHER);
        assert!(created.exit_portal.is_some());
        assert_eq!(
            created.rotation,
            PortalRotation::new(PortalAngle::Turn(0.0), PortalAngle::Turn(0.0))
        );

        game.world_debug = true;
        assert_eq!(
            game.level_find_or_create_portal_exit(overworld, [0, 64, 0], [0.6, 1.8]),
            Ok(created)
        );
        game.world_debug = false;

        // Subsequent read finds the newly built exit.
        let found = game
            .level_portal_destination(overworld, [0, 64, 0], [0.6, 1.8])
            .expect("read finds created portal");
        assert_eq!(found, created);
    }

    #[test]
    #[ignore = "daily"]
    fn nether_portal_across_chunk_edge_and_arrival() {
        let mut resources = None;
        let mut game = server_game(&mut resources);
        let overworld = game.level("minecraft:overworld").unwrap();

        let portal_x = game
            .pack
            .assets
            .registry
            .default_state("minecraft:nether_portal")
            .unwrap();
        let b = game.res.behaviours();
        let portal_z = b
            .table
            .with_text(portal_x, b.props.axis, "z")
            .unwrap_or(portal_x);

        // Entry portal in Overworld at x=15..16 (spanning chunks (0,0) and (1,0)), y=70..73, z=0.
        game.streaming
            .insert_remote(&mut game.world, Chunk::empty(0, 0));
        game.streaming
            .insert_remote(&mut game.world, Chunk::empty(1, 0));
        for dx in 0..2 {
            for dy in 0..3 {
                game.world.set(15 + dx, 70 + dy, 0, portal_x).unwrap();
            }
        }

        // Open Nether with a Z-axis 2x3 exit portal at x=0, y=70..73, z=1..3.
        game.enter_level(Dim::Nether).unwrap();
        load_chunk_square(&mut game, 0, 0, 2);
        for dz in 0..2 {
            for dy in 0..3 {
                game.world.set(0, 70 + dy, 1 + dz, portal_z).unwrap();
            }
        }
        game.enter_level(Dim::Overworld).unwrap();

        // Unload chunk (1, 0) in Overworld: entry rectangle touches it -> ChunksNotLoaded.
        let saved = game.world.chunks.remove(&(1, 0)).unwrap();
        assert_eq!(
            game.level_portal_destination(overworld, [15, 70, 0], [0.6, 1.8]),
            Err(PortalError::ChunksNotLoaded)
        );

        // Reload chunk (1, 0): full 2-wide entry portal is measured.
        game.world.chunks.insert((1, 0), saved);
        let exit = game
            .level_portal_destination(overworld, [15, 70, 0], [0.6, 1.8])
            .expect("portal destination succeeds once far chunk loads");
        assert_eq!(exit.level.dimension(), DimensionKey::NETHER);
        assert_eq!(exit.pos, [0.5, 70.0, 1.5]);
        assert_eq!(
            exit.rotation,
            PortalRotation::new(PortalAngle::Turn(90.0), PortalAngle::Turn(0.0))
        );
        let shape = exit.exit_portal.expect("nether exit has shape");
        assert!(!shape.x_axis);
        assert_eq!(shape.bottom_left, [0, 70, 1]);
        assert_eq!((shape.width, shape.height), (2, 3));
    }

    #[test]
    #[ignore = "daily"]
    fn gateway_targets_are_available_before_the_exit_chunks_load() {
        let mut resources = None;
        let mut game = server_game(&mut resources);
        let overworld = game.level("minecraft:overworld").unwrap();
        let gateway = game
            .pack
            .assets
            .registry
            .default_state("minecraft:end_gateway")
            .unwrap();
        let entrance = [1, 64, 0];
        load_chunk_square(&mut game, 0, 0, 0);
        assert_eq!(
            overworld.end_gateway_target(&game, entrance),
            Err(PortalError::NotAPortal)
        );
        game.world.set(1, 64, 0, gateway).unwrap();
        game.enter_level(Dim::End).unwrap();
        let end = game.level("minecraft:the_end").unwrap();
        assert_eq!(
            end.end_gateway_target(&game, [8192, 64, 0]),
            Err(PortalError::ChunksNotLoaded)
        );
        load_chunk_square(&mut game, 0, 0, 0);
        game.world.set(1, 64, 0, gateway).unwrap();
        // Only the End searches for a missing exit, even with identical entrances.
        assert_eq!(
            overworld.end_gateway_target(&game, entrance),
            Err(PortalError::NoExit)
        );
        assert_eq!(
            end.end_gateway_target(&game, entrance),
            Ok(EndGatewayTarget::SearchStart([1024.0, 75.0, 0.0]))
        );
        assert_eq!(
            end.portal_destination(&game, entrance, [0.6, 1.8]),
            Err(PortalError::NoExit)
        );
        for (exact_teleport, expected) in [
            (false, EndGatewayTarget::NearExit([4096.5, 81.0, -3071.5])),
            (true, EndGatewayTarget::Exact([4096.5, 81.0, -3071.5])),
        ] {
            game.world.block_entities.insert(
                (1, 64, 0),
                BlockEntity::EndGateway(EndGateway {
                    exit_portal: Some([4096, 81, -3072]),
                    exact_teleport,
                    ..EndGateway::default()
                }),
            );
            assert_eq!(end.end_gateway_target(&game, entrance), Ok(expected));
            assert_eq!(
                end.portal_destination(&game, entrance, [0.6, 1.8]),
                Err(PortalError::ChunksNotLoaded)
            );
        }
    }

    #[test]
    #[ignore = "daily"]
    fn end_portal_and_end_gateway_destinations() {
        let mut resources = None;
        let mut game = server_game(&mut resources);
        let overworld = game.level("minecraft:overworld").unwrap();
        let end = LevelRef::new(overworld.epoch(), DimensionKey::END);

        let end_portal = game
            .pack
            .assets
            .registry
            .default_state("minecraft:end_portal")
            .unwrap();
        let end_gateway = game
            .pack
            .assets
            .registry
            .default_state("minecraft:end_gateway")
            .unwrap();
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();

        // Set Overworld spawn and spawn angle.
        game.streaming
            .insert_remote(&mut game.world, Chunk::empty(0, 0));
        game.level.world_spawn = Some([4, 64, 4]);
        game.level.world_spawn_angle = [30.0, 12.0];
        game.world.set(4, 69, 4, stone).unwrap();
        game.world.set(0, 64, 0, end_portal).unwrap();

        // Into the End while End is not open -> ChunksNotLoaded.
        assert_eq!(
            game.level_portal_destination(overworld, [0, 64, 0], [0.6, 1.8]),
            Err(PortalError::ChunksNotLoaded)
        );

        // Open End, load chunk containing END_SPAWN ([100, 50, 0] -> chunk (6, 0)) and (0, 0).
        game.enter_level(Dim::End).unwrap();
        game.streaming
            .insert_remote(&mut game.world, Chunk::empty(6, 0));
        game.streaming
            .insert_remote(&mut game.world, Chunk::empty(0, 0));
        game.world.set(0, 64, 0, end_portal).unwrap();

        // Out of the End -> Overworld world spawn with Turn(30), Turn(12).
        let out_of_end = game
            .level_portal_destination(end, [0, 64, 0], [0.6, 1.8])
            .expect("out of End succeeds");
        assert_eq!(out_of_end.level.dimension(), DimensionKey::OVERWORLD);
        assert_eq!(out_of_end.pos, [4.5, 70.0, 4.5]);
        assert_eq!(
            out_of_end.rotation,
            PortalRotation::new(PortalAngle::Turn(30.0), PortalAngle::Turn(12.0))
        );
        assert_eq!(out_of_end.exit_portal, None);

        // Into the End (from parked Overworld) -> END_SPAWN, Set(90), Turn(0), no platform built.
        let into_end = game
            .level_portal_destination(overworld, [0, 64, 0], [0.6, 1.8])
            .expect("into End succeeds");
        assert_eq!(into_end.level.dimension(), DimensionKey::END);
        assert_eq!(into_end.pos, [100.5, 50.0, 0.5]);
        assert_eq!(
            into_end.rotation,
            PortalRotation::new(PortalAngle::Set(90.0), PortalAngle::Turn(0.0))
        );
        assert_eq!(into_end.exit_portal, None);
        // Verify no obsidian platform was built under END_SPAWN.
        assert_eq!(&*game.block_name([100, 49, 0]), "minecraft:air");

        // End gateway without stored exit -> NoExit.
        game.world.set(2, 64, 2, end_gateway).unwrap();
        game.world
            .block_entities
            .insert((2, 64, 2), BlockEntity::EndGateway(EndGateway::default()));
        assert_eq!(
            game.level_portal_destination(end, [2, 64, 2], [0.6, 1.8]),
            Err(PortalError::NoExit)
        );
        assert_eq!(
            game.level_find_or_create_portal_exit(end, [2, 64, 2], [0.6, 1.8]),
            Err(PortalError::NoExit)
        );

        // End gateway with exact stored exit.
        game.world.block_entities.insert(
            (2, 64, 2),
            BlockEntity::EndGateway(EndGateway {
                exit_portal: Some([100, 50, 0]),
                exact_teleport: true,
                ..EndGateway::default()
            }),
        );
        let gw_exact = game
            .level_portal_destination(end, [2, 64, 2], [0.6, 1.8])
            .expect("exact gateway exit succeeds");
        assert_eq!(gw_exact.level, end);
        assert_eq!(gw_exact.pos, [100.5, 50.0, 0.5]);
        assert_eq!(
            gw_exact.rotation,
            PortalRotation::new(PortalAngle::Turn(0.0), PortalAngle::Turn(0.0))
        );
        assert_eq!(gw_exact.exit_portal, None);
    }
}

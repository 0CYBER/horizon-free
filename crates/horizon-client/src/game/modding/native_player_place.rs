//! Block placement from mod code: `level_set_block` with a placement's flags, then `setPlacedBy`,
//! either on the level directly (`level_place_block`) or in a player's turn (`player_place_block`).
use super::{Game, native_server::PlayerRead};
use horizon_core::position::BlockPos;
use horizon_world::registry::BlockStateId;
use mod_api::{
    BlockUpdateFlags, LevelRef, LevelWriteError, PlayerRef, PlayerWorldRefusal as Refusal,
};

fn placement_flags(update_neighbour_shapes: bool) -> BlockUpdateFlags {
    let mut flags = BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS;
    if !update_neighbour_shapes {
        flags = flags | BlockUpdateFlags::KNOWN_SHAPE;
    }
    flags
}

impl Game<'_> {
    /// Runs vanilla `Block.setPlacedBy`; the caller processes the level events it queued
    /// after the `BlockPart::set_placed_by` hook, as the hand placement path does.
    fn run_set_placed_by(&mut self, at: BlockPos, state: BlockStateId) {
        self.with_level(|b, level, ticks| b.set_placed_by_state(level, ticks, at, state));
    }

    /// Writes `state` at `pos` on the level in place with a placement's flags, then runs
    /// `Block.setPlacedBy` with no player; `Ok(false)` when the write is refused.
    pub(super) fn level_place_block(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        state: BlockStateId,
        update_neighbour_shapes: bool,
    ) -> Result<bool, LevelWriteError> {
        let flags = placement_flags(update_neighbour_shapes);
        if !self.level_set_block(level, pos, state, flags)? {
            return Ok(false);
        }
        let at = BlockPos::new(pos[0], pos[1], pos[2]);
        self.run_set_placed_by(at, state);
        self.block_set_placed_by(level, at, None, None);
        let _ = self.process_level_events();
        Ok(true)
    }

    /// The one block write (`level_set_block`, its block entity included) with a placement's
    /// flags, then `Block.setPlacedBy` in the player's turn; nothing else of `BlockItem.place`.
    pub(super) fn player_place_block(
        &mut self,
        player: PlayerRef,
        level: LevelRef,
        pos: [i32; 3],
        state: BlockStateId,
        update_neighbour_shapes: bool,
    ) -> Result<(), Refusal> {
        if !self.is_logical_server() {
            return Err(Refusal::Client);
        }
        let dead = match self.player_handle_read(player).ok_or(Refusal::Stale)? {
            PlayerRead::Acting { .. } => self
                .player
                .as_ref()
                .is_none_or(|p| p.health.health() <= 0.0),
            PlayerRead::Guest(g) => g.dead,
        };
        if dead {
            return Err(Refusal::Dead);
        }
        if self.pack.assets.registry.state(state).is_none() {
            return Err(Refusal::UnknownState);
        }
        if self.native_level_world(level).is_none() {
            return Err(Refusal::StaleLevel);
        }
        if level.dimension() != self.dim.key() {
            return Err(Refusal::OtherLevel);
        }
        let [x, y, z] = pos;
        if !self.world.shape.contains_y(y)
            || !(-30_000_000..30_000_000).contains(&x)
            || !(-30_000_000..30_000_000).contains(&z)
        {
            return Err(Refusal::OutOfWorld { pos });
        }
        if !self.world.loaded(x, z) {
            return Err(Refusal::NotLoaded { pos });
        }
        if self.world.block(x, y, z) == state {
            return Err(Refusal::Unchanged);
        }
        let flags = placement_flags(update_neighbour_shapes);
        // The write is `level_set_block`'s, on the level as it stands (a guest's turn is not
        // the authoritative level); only `setPlacedBy` runs in the player's turn.
        match self.level_set_block(level, pos, state, flags) {
            Ok(true) => {}
            Ok(false) => return Err(Refusal::Unchanged),
            Err(_) => return Err(Refusal::Stale),
        }
        let at = BlockPos::new(x, y, z);
        let ran = self.native_as_player_handle(player, |game| {
            game.run_set_placed_by(at, state);
            game.block_set_placed_by_at(at, None, None);
            let _ = game.process_level_events();
        });
        if ran { Ok(()) } else { Err(Refusal::Stale) }
    }

    /// Ask `Block.getStateForPlacement` for `block` at `context` without mutating the level,
    /// notifying neighbours, loading chunks, advancing the level random, or enqueueing ticks.
    pub(super) fn level_state_for_placement(
        &mut self,
        level: LevelRef,
        block: mod_api::BlockKey,
        context: &mod_api::PlacementContext,
    ) -> Result<Option<BlockStateId>, mod_api::LevelReadError> {
        self.native_level_world_result(level)?;
        if level.dimension() != self.dim.key() {
            return Err(mod_api::LevelReadError::Unavailable);
        }
        if !context.hit.iter().all(|v| v.is_finite()) {
            return Ok(None);
        }
        let source = match context.source {
            mod_api::PlacementSource::Player {
                yaw,
                pitch,
                sneaking,
            } if yaw.is_finite() && pitch.is_finite() => {
                horizon_world::level::PlacementSource::Player {
                    yaw,
                    pitch,
                    sneaking,
                }
            }
            mod_api::PlacementSource::Directional { direction } => {
                horizon_world::level::PlacementSource::Directional { direction }
            }
            _ => return Ok(None),
        };
        let shape = self.world.shape;
        let min_y = shape.min_y;
        let logical_max_y = min_y
            .saturating_add(shape.logical_height)
            .min(shape.max_y());
        let pos = context.pos;
        if pos.y < min_y
            || pos.y >= logical_max_y
            || !(-30_000_000..30_000_000).contains(&pos.x)
            || !(-30_000_000..30_000_000).contains(&pos.z)
            || !self.world.loaded(pos.x, pos.z)
        {
            return Ok(None);
        }
        let Some(block_id) = super::api_values::behavior_block(block, self.res.behaviours()) else {
            return Ok(None);
        };
        let item = match context.item {
            None => String::new(),
            Some(key) => {
                let Some(id) = mod_api::__private::item_key_id(key) else {
                    return Ok(None);
                };
                id.to_owned()
            }
        };
        let engine_ctx = horizon_world::level::PlacementContext {
            pos: context.pos,
            hit_pos: context.hit_pos,
            face: context.face,
            hit: horizon_core::geometry::Vec3::new(context.hit[0], context.hit[1], context.hit[2]),
            inside: context.inside,
            source,
            item,
            replace_clicked: context.replace_clicked,
        };
        let state = self.with_level_dry(|behaviours, live, ticks| {
            let mut dry =
                crate::game::remote::dry_level::DryLevel::new(live).with_max_y(logical_max_y);
            behaviours.state_for_placement_context(&mut dry, ticks, block_id, &engine_ctx)
        });
        Ok(state)
    }
}

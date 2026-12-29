//! The entity-aware fit test shared by client and server mod hosts.
use super::{COLLISION_CELLS, Game, aabb_of};
use crate::game::{commands::Target, ghasts::stops_movers, minecarts::Shape};
use horizon_client::mobs::{Species, happy_ghast};
use horizon_core::{
    geometry::{Aabb, COLLISION_EPSILON, Vec3},
    position::BlockPos,
};
use horizon_world::{
    block_collision_scan::{BlockCollisionScan, scan_cells},
    collision_context::{CollisionContext, EntityContextKind},
    entity_obstruction::shape_meets_box,
};
use mod_api::{EntityRef, LevelRef};

/// The parts of the source that EntityGetter and the border need after the block walk.
#[derive(Clone, Copy)]
struct Source {
    entity: EntityRef,
    root: EntityRef,
    position: [f64; 3],
    kind: Mover,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mover {
    Player,
    HappyGhast,
    BoatOrCart,
    Other,
}

impl Game<'_> {
    /// CollisionGetter.noCollision checks blocks first, then entities, then the border.
    /// No source means no border, even when the proposed box straddles a wall.
    pub(in crate::game) fn level_no_collision(
        &self,
        level: LevelRef,
        entity: Option<EntityRef>,
        aabb: [f64; 6],
    ) -> Option<bool> {
        let bounds = aabb_of(aabb)?;
        // Leave room for the padded scan cursor. An f64 saturated to an i32 could
        // otherwise wrap a box spanning the whole world into a handful of cells.
        if aabb.iter().any(|v| v.abs() >= f64::from(i32::MAX - 1))
            || scan_cells(bounds)? > COLLISION_CELLS
        {
            return None;
        }
        let mut columns = self.collision_columns(level)?;
        let mut context = CollisionContext::empty(false);
        let source = if let Some(entity) = entity {
            if self.entity_level(entity)? != level {
                return None;
            }
            // Some client copies (e.g. displays) have only a tracked position.
            let target = self.native_entity_read_target(entity).or_else(|| {
                self.native_client_tracked(entity)
                    .map(|_| Target::Other(entity.id()))
            })?;
            let position = self.entity_position(entity)?;
            let root = self.entity_root_vehicle(entity)?;
            let mob = match target {
                Target::Mob(id) => Some(self.mob_by_id(id)?),
                _ => None,
            };
            (context, columns.scene.subject) = self.entity_collision_context(entity, target)?;
            let kind =
                if target.is_player() || mob.is_some_and(|m| &*m.kind.id == "minecraft:player") {
                    context = context.with_entity_kind(EntityContextKind::Player);
                    Mover::Player
                } else if mob.is_some_and(|m| m.species() == Species::HappyGhast) {
                    Mover::HappyGhast
                } else if matches!(target, Target::Boat(_) | Target::Cart(_)) {
                    if matches!(target, Target::Cart(_)) && self.minecart_improvements() {
                        columns.ignored = self.minecart_ignored_blocks(position);
                    }
                    Mover::BoatOrCart
                } else {
                    Mover::Other
                };
            Some(Source {
                entity,
                root,
                position,
                kind,
            })
        } else {
            None
        };
        if BlockCollisionScan::any_collision(&mut columns, context, bounds, false, COLLISION_CELLS)
            .ok()?
            || self.has_entity_collision(level, source, bounds)?
        {
            return Some(false);
        }
        if let Some(Source {
            position: [x, _, z],
            ..
        }) = source
        {
            let border = self.border.geometry();
            if border.is_inside_close_to_border(x, z, bounds) {
                let shape = border.collision_shape().ok()?;
                return Some(!shape_meets_box(&shape, bounds).ok()?);
            }
        }
        Some(true)
    }

    /// The experimental MinecartCollisionContext ignores the block supporting the
    /// cart's current rail and, on a slope, the block at its high end.
    fn minecart_ignored_blocks(&self, [x, y, z]: [f64; 3]) -> [Option<BlockPos>; 2] {
        let [x, y, z] = self.rail_block(Vec3::new(x, y, z));
        let Some(rail) = self.rail(None, x, y, z) else {
            return [None; 2];
        };
        let rail_pos = BlockPos::new(x, y, z);
        let uphill = match rail.shape {
            Shape::AscendingEast => Some(rail_pos.offset(1, 0, 0)),
            Shape::AscendingWest => Some(rail_pos.offset(-1, 0, 0)),
            Shape::AscendingSouth => Some(rail_pos.offset(0, 0, 1)),
            Shape::AscendingNorth => Some(rail_pos.offset(0, 0, -1)),
            _ => None,
        };
        [Some(rail_pos.offset(0, -1, 0)), uphill]
    }

    /// EntityGetter.getEntityCollisions tests the inflated box itself. It doesn't
    /// intersect the resulting shapes with the original box a second time.
    fn has_entity_collision(
        &self,
        level: LevelRef,
        source: Option<Source>,
        bounds: Aabb,
    ) -> Option<bool> {
        if bounds.average_size() < COLLISION_EPSILON {
            return Some(false);
        }
        let e = COLLISION_EPSILON;
        let area = bounds.inflate(Vec3::new(e, e, e));
        if level.dimension() != self.native_level_key() {
            return self.viewed_entity_collision(level, area);
        }
        // The remote client's mod-declared entities live in a separate packet
        // table and have no entry in the resident entity lists.
        if self.remote.is_some()
            && self
                .collidable_general_entities()
                .into_iter()
                .any(|(id, root, body)| {
                    area.intersects(body)
                        && source.is_none_or(|s| s.root.id() != root.unwrap_or(id))
                })
        {
            return Some(true);
        }
        let vehicle = source.is_some_and(|s| s.kind == Mover::BoatOrCart);
        let candidates = self.level_entities_in(
            level,
            area.min_position().components(),
            area.max_position().components(),
        )?;
        for other in candidates {
            if source.is_some_and(|s| s.entity == other) {
                continue;
            }
            let Some(target) = self.native_entity_read_target(other) else {
                continue;
            };
            let collides = match target {
                Target::Boat(_) => true,
                Target::Cart(_) => vehicle,
                Target::Player => {
                    vehicle
                        && self.player.as_ref().is_some_and(|p| {
                            !p.spectator && !p.health.dead_or_dying() && !p.on_climbable
                        })
                }
                Target::Guest(conn) => {
                    vehicle
                        && self.command_guest(conn).is_some_and(|g| {
                            !g.dead
                                && g.health > 0.0
                                && !g.spectator()
                                && g.motion.as_deref().is_none_or(|p| !p.on_climbable)
                        })
                }
                Target::Mob(id) => {
                    let mob = self.mob_by_id(id)?;
                    if mob.extra.spectator || !mob.alive() {
                        continue;
                    }
                    if stops_movers(mob) || vehicle && mob.pushable() {
                        true
                    } else if mob.species() == Species::HappyGhast && !mob.is_baby() {
                        match source {
                            Some(s) if s.kind == Mover::Player && !self.is_logical_server() => {
                                happy_ghast::collides_with_player(mob, s.position[1])
                            }
                            Some(s) if s.kind == Mover::HappyGhast => {
                                self.entity_is_vehicle(other)?
                            }
                            _ => false,
                        }
                    } else {
                        false
                    }
                }
                Target::General(id) => self.general_row(id)?.is_collidable(),
                _ => false,
            };
            if collides {
                if let Some(s) = source
                    && self.entity_root_vehicle(other)? == s.root
                {
                    continue;
                }
                return Some(true);
            }
        }
        Some(false)
    }
}

#[cfg(test)]
#[path = "no_collision/parity.rs"]
mod parity;

#[cfg(test)]
#[path = "no_collision/tests.rs"]
mod tests;

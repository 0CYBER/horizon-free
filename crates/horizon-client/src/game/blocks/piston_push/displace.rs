//! Collided entity displacement (`Entity.move(MoverType, Vec3)`) for `EntityRef::displace`.
use super::*;

impl Game<'_> {
    /// A mod's move shares the piston budget and collision scan, but not a
    /// block push's restitution, arrow release or other changes to velocity.
    pub(in crate::game) fn displace_walk_entity(
        &mut self,
        handle: EntityHandle,
        delta: Vec3,
        mover: MoverType,
    ) -> Option<Vec3> {
        let target = MoveWho::Entity(handle);
        let (id, position, bounds, on_ground, step, no_physics) = with_entity!(self, handle, e => {
            if !e.is_alive() || e.is_removed() {
                return None;
            }
            let stored = self.persist.no_physics.get(&e.id()).copied();
            (e.id(), e.position(), Entity::bounds(e), e.on_ground(), e.get_step_height(), e.no_physics(stored))
        });
        let mut gate = self.entity_move(target, mover, delta);
        if gate.skipped() {
            return Some(Vec3::ZERO);
        }
        let mut movement = gate.delta();
        if mover == MoverType::Piston {
            movement = self.limit_piston(target, movement)?;
            if movement == Vec3::ZERO {
                return Some(Vec3::ZERO);
            }
        }
        let mut stuck = Vec3::ZERO;
        let moved = if no_physics {
            movement
        } else {
            // Entity.move consumes the pending multiplier even on a piston
            // move, but only other causes scale their displacement by it.
            stuck = match handle {
                EntityHandle::Mob(i) => self.mobs[i].stuck_multiplier,
                EntityHandle::ArmorStand(i) => self.armor_stands[i].stuck,
                EntityHandle::Projectile(i) => self.creatures.projectiles[i].stuck_speed,
                EntityHandle::Tnt(i) => self.tnts[i].stuck,
                EntityHandle::Item(i) => self.dropped[i].stuck,
                EntityHandle::Orb(i) => self.orbs[i].stuck,
                EntityHandle::Boat(i) => self.boats[i].stuck,
                EntityHandle::Cart(i) => self.carts[i].stuck,
                _ => Vec3::ZERO,
            };
            if mover != MoverType::Piston && stuck.length_squared() > 1.0e-7 {
                movement = movement.multiply(stuck);
            }
            let step = match handle {
                EntityHandle::Mob(i) => self.mobs[i].max_up_step(&self.motion.attributes),
                _ => step,
            };
            let entities = match handle {
                EntityHandle::Boat(_) | EntityHandle::Cart(_) => {
                    let area =
                        horizon_core::geometry::entity_collision_bounds(movement, bounds, step)
                            .inflate(Vec3::new(1.0e-7, 1.0e-7, 1.0e-7));
                    self.boat_obstacles(id, area)
                }
                _ => self.pushed_entity_colliders(target),
            };
            let tnt = match handle {
                EntityHandle::Tnt(i) => Some(&self.tnts[i]),
                _ => None,
            };
            pushed_movement(
                &mut gate,
                SceneCollisions {
                    world: &self.world,
                    binding: self.collision,
                    subject: tnt.map(|t| t.powder_snow_subject(&self.loop_context)),
                },
                self.border.geometry(),
                [position.x, position.z],
                bounds,
                movement,
                step,
                on_ground,
                tnt.map(|t| t.collision_context()),
                &entities,
            )
            .ok()?
        };
        let to = position.add_vector(moved);
        if !super::super::native_entity_moves::in_bounds([to.x, to.y, to.z]) {
            return None;
        }
        if stuck.length_squared() > 1.0e-7 {
            match handle {
                EntityHandle::Mob(i) => self.mobs[i].stuck_multiplier = Vec3::ZERO,
                EntityHandle::ArmorStand(i) => self.armor_stands[i].stuck = Vec3::ZERO,
                EntityHandle::Projectile(i) => self
                    .creatures
                    .projectiles
                    .update(i, |p| p.stuck_speed = Vec3::ZERO),
                EntityHandle::Tnt(i) => self.tnts[i].stuck = Vec3::ZERO,
                EntityHandle::Item(i) => self.dropped[i].stuck = Vec3::ZERO,
                EntityHandle::Orb(i) => self.orbs[i].stuck = Vec3::ZERO,
                EntityHandle::Boat(i) => self.boats.update(i, |b| b.stuck = Vec3::ZERO),
                EntityHandle::Cart(i) => self.carts.update(i, |c| c.stuck = Vec3::ZERO),
                _ => unreachable!(),
            }
        }
        let applied = with_entity_mut!(self, handle, e => {
            e.set_on_ground(movement.y < 0.0 && movement.y != moved.y);
            if moved != Vec3::ZERO {
                e.move_entity(&mut gate, moved);
            }
            // Shulker.setPos can snap the resolved move back to the same block.
            e.position().subtract(position)
        });
        if let EntityHandle::Mob(i) = handle {
            let mob = &mut self.mobs[i];
            if no_physics {
                mob.horizontal_collision = false;
                mob.vertical_collision = false;
                mob.vertical_collision_below = false;
            } else {
                mob.horizontal_collision = (movement.x - moved.x).abs() >= f64::from(1.0e-5_f32)
                    || (movement.z - moved.z).abs() >= f64::from(1.0e-5_f32);
                mob.vertical_collision = movement.y != moved.y;
                mob.vertical_collision_below = mob.vertical_collision && movement.y < 0.0;
            }
        }
        if applied != Vec3::ZERO {
            self.entity_section_moved_id(id);
            self.tell_entity_sections();
        }
        Some(applied)
    }
}

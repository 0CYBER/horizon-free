//! The cart's `Entity.move` — `AbstractMinecart.move`'s own tick move through
//! the move gate (arismoko/horizon#2414) — in its own module so `minecarts.rs` keeps its size.
use super::Game;
use super::minecarts::{CartKind, Minecart};
use horizon_client::collisions::SceneCollisions;
use horizon_core::geometry::Vec3;
impl Game<'_> {
    /// `AbstractMinecart.move`: the experimental movement rides on
    /// `NewMinecartBehavior.pushAndPickupEntities` after the move, and
    /// when that picks a rider up without pushing anything the remainder
    /// of the move runs again; the old movement instead applies the
    /// block effects here, as its `move` does.
    pub(super) fn move_cart(&mut self, c: &mut Minecart, delta: Vec3) {
        let to = c.position.add_vector(delta);
        let (horizontal, vertical) = self.move_cart_once(c, delta);
        if self.minecart_improvements() {
            if self.new_cart_push_and_pickup(c, horizontal, vertical) {
                let rest = to.subtract(c.position);
                self.move_cart_once(c, rest);
            }
        } else {
            self.cart_block_effects(c, None);
        }
    }
    /// One `Entity.move` for a cart: collisions zero the blocked
    /// components, the world border's walls among them
    /// (`CollisionGetter.borderCollision`, asked for every entity).
    /// Returns the horizontal and vertical collision flags the move
    /// ended with.
    fn move_cart_once(&self, c: &mut Minecart, delta: Vec3) -> (bool, bool) {
        // The cart's own move is a self move (arismoko/horizon#2414: vanilla's
        // `AbstractMinecart.move` passes SELF for its own tick); PR 1a
        // records the movement unchanged.
        let mut gate = horizon_client::move_gate::armed(
            &self.loop_context,
            c.id,
            c.kind.id(),
            horizon_world::entity_move::MoverType::SelfMovement,
            delta,
        );
        if gate.skipped() {
            return (false, false);
        }
        let mut delta = gate.delta();
        // Entity.move: a stuck multiplier scales this move and zeroes the velocity.
        if c.stuck.length_squared() > 1.0e-7 {
            delta = delta.multiply(c.stuck);
            c.stuck = Vec3::ZERO;
            c.velocity = Vec3::ZERO;
        }
        let scene = SceneCollisions {
            world: &self.world,
            binding: self.collision,
            subject: None,
        };
        // A zero move stays zero whatever surrounds it (`Entity.collide`, and the
        // step-up needs a blocked horizontal move): a cart standing on its rails,
        // as most do, gathers no entity boxes.
        let entities = if delta.length_squared() == 0.0 {
            Vec::new()
        } else {
            self.cart_entity_collisions(c)
        };
        let mut scene = horizon_client::collisions::EntityCollisions {
            blocks: scene,
            entities: &entities,
            border: Some((self.border.geometry(), [c.position.x, c.position.z])),
        };
        let mut vertical = false;
        if let Ok(moved) = horizon_client::move_gate::entities_resolve(
            &mut gate,
            &mut scene,
            c.bounds(),
            delta,
            0.0,
            c.on_ground,
        ) {
            // `Entity.move`: a step cut short to under `sqrt(1e-7)` is dropped, as for items and
            // TNT; a derailed cart that has nearly stopped on the ground stays put.
            if horizon_client::entities::move_applies(delta, moved) {
                c.fall_distance = self.vehicle_fall_reset(c.fall_distance, c.position, moved);
                c.position = Vec3::new(
                    c.position.x + moved.x,
                    c.position.y + moved.y,
                    c.position.z + moved.z,
                );
            }
            if delta.y != 0.0
                || self.loop_context.side() == horizon_world::native_load_context::LoopSide::Server
            {
                c.on_ground = delta.y < 0.0 && moved.y > delta.y;
                horizon_client::entities::check_body_support(
                    &mut scene.blocks,
                    c.position,
                    c.bounds(),
                    c.on_ground,
                    Some(moved),
                    None,
                    &mut c.support,
                );
            }
            // Entity.restituteMovementAfterCollisions: Mth.equal uses a
            // 1e-5 tolerance on x/z (exact on y), so a tiny clip is not a
            // collision. TNT carts use horizontalCollision to detonate.
            c.horizontal_collision =
                (moved.x - delta.x).abs() >= 1.0e-5 || (moved.z - delta.z).abs() >= 1.0e-5;
            if (moved.x - delta.x).abs() >= 1.0e-5 {
                c.velocity.x = 0.0;
            }
            if (moved.z - delta.z).abs() >= 1.0e-5 {
                c.velocity.z = 0.0;
            }
            vertical = moved.y != delta.y;
            if vertical {
                c.velocity.y = 0.0;
            }
            // Entity.checkFallDamage: the move's drop counts (not in water, as of
            // the tick before: `isInWater` is `wasTouchingWater`),
            // and a landing hands the whole fall to causeFallDamage, which
            // sets a TNT minecart off at (fall / 10) squared.
            if moved.y < 0.0 && !c.in_water {
                c.fall_distance -= f64::from(moved.y as f32);
            }
            // A move up or none leaves the fall as it is (a saved one too).
            if c.on_ground {
                if c.kind == CartKind::Tnt && c.fall_distance >= 3.0 {
                    let power = c.fall_distance / 10.0;
                    c.fall_blast = Some(power * power);
                }
                c.fall_distance = 0.0;
            }
        }
        (c.horizontal_collision, vertical)
    }
}

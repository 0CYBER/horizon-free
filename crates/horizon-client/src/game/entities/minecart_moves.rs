//! The cart's `Entity.move` — `AbstractMinecart.move`'s own tick move through
//! the move gate (arismoko/horizon#2414) — in its own module so `minecarts.rs` keeps its size.
use super::Game;
use super::minecarts::{CartKind, Minecart, RiderFall};
use horizon_client::collisions::{PowderSnowSubject, SceneCollisions};
use horizon_client::entities::body_blocks::{BodyOnBlocks, BounceRules};
use horizon_client::entity_rules::EntityRules;
use horizon_core::{geometry::Vec3, position::BlockPos};
impl Game<'_> {
    /// A boat or a minecart at `position`, for what the block under it does to its speed.
    pub(super) fn on_blocks(&self, position: Vec3, support: Option<BlockPos>) -> BodyOnBlocks<'_> {
        BodyOnBlocks {
            world: &self.world,
            facts: self.res.facts(),
            blocks: self.world_movement(),
            position,
            support,
        }
    }
    /// `AbstractMinecart.move`: the experimental movement rides on
    /// `NewMinecartBehavior.pushAndPickupEntities` after the move, and
    /// when that picks a rider up without pushing anything the remainder
    /// of the move runs again; the old movement instead applies the
    /// block effects here, as its `move` does.
    pub(super) fn move_cart(&mut self, c: &mut Minecart, delta: Vec3) {
        let from = c.position;
        let to = from.add_vector(delta);
        let moved = self.move_cart_once(c, delta);
        if self.minecart_improvements() {
            // The behavior checks the whole step after any second move.
            let (horizontal, vertical) = moved.unwrap_or_default();
            if self.new_cart_push_and_pickup(c, horizontal, vertical) {
                let _ = self.move_cart_once(c, to.subtract(c.position));
            }
        } else if moved.is_some() {
            // The old behavior checks the fall at the new position first,
            // then checks the move's drop separately.
            self.cart_block_effects(c, None);
            self.cart_fall(c, from.y - c.position.y);
        }
    }
    /// `Entity.updateFallDistanceAndCheckFallDamage` uses the last fluid sample
    /// on every check, including checks with zero displacement. Water visited
    /// in this tick's block passes also cancels the drop. Only the server
    /// owns a cart's fall and the damage handed on to its riders.
    pub(super) fn cart_fall(&mut self, c: &mut Minecart, drop: f64) {
        if self.remote.is_some() || self.options.execution_role.is_client() {
            return;
        }
        c.fall_distance += drop.max(0.0);
        if c.touched_water || c.in_water {
            c.fall_distance = 0.0;
        } else if c.in_lava {
            c.fall_distance *= 0.5;
        }
        if !c.on_ground {
            return;
        }
        let (at, bounds) = (c.position, c.bounds());
        if c.fall_distance > 0.0 {
            let support = c.support.supporting_block;
            if let Some((distance, modifier, source)) =
                self.non_living_fall_on(c.id, at, bounds, support, c.fall_distance)
            {
                if c.kind == CartKind::Tnt && distance >= 3.0 {
                    let power = distance / 10.0;
                    c.fall_blast.get_or_insert(power * power);
                }
                c.rider_falls.push(RiderFall {
                    riders: self.fall_riders(c.id),
                    distance,
                    modifier,
                    source,
                });
            }
            self.post_landing_event(at, support, false);
        }
        c.fall_distance = 0.0;
    }
    /// One `Entity.move` for a cart: collisions zero the blocked
    /// components, the world border's walls among them
    /// (`CollisionGetter.borderCollision`, asked for every entity).
    /// Returns the horizontal and vertical collision flags the move
    /// ended with, none when a listener skipped it.
    fn move_cart_once(&self, c: &mut Minecart, delta: Vec3) -> Option<(bool, bool)> {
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
            return None;
        }
        let mut delta = gate.delta();
        // Entity.move: a stuck multiplier scales this move and zeroes the velocity.
        if c.stuck.length_squared() > 1.0e-7 {
            delta = delta.multiply(c.stuck);
            c.stuck = Vec3::ZERO;
            c.velocity = Vec3::ZERO;
        }
        let subject = PowderSnowSubject::falling(c.fall_distance).with_walkable(
            &self.loop_context,
            c.id,
            horizon_client::motion::powder_snow_walkable,
        );
        let scene = SceneCollisions {
            world: &self.world,
            binding: self.collision,
            subject: Some(subject),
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
        if let Ok(moved) = horizon_client::move_gate::entities_resolve_with_context(
            &mut gate,
            &mut scene,
            c.bounds(),
            delta,
            0.0,
            c.on_ground,
            SceneCollisions::subject_context(Some(subject), c.position.y),
        ) {
            // `Entity.move`: a step cut short to under `sqrt(1e-7)` is dropped, as for items and
            // TNT; a derailed cart that has nearly stopped on the ground stays put.
            if horizon_client::entities::move_applies(delta, moved) {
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
            vertical = moved.y != delta.y;
            let rules = BounceRules {
                gravity: c.get_gravity(),
                // AbstractMinecart.getAirDrag
                air_drag: 0.95,
                bounciness: 0.0,
                living: false,
            };
            c.velocity = self
                .on_blocks(c.position, c.support.supporting_block)
                .restitute(rules, c.velocity, delta, moved);
        }
        Some((c.horizontal_collision, vertical))
    }
}

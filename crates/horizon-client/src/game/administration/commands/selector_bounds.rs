//! The physical bounds already kept for selector targets. This is not a
//! rendered box or a new source of entity dimensions.
use super::{Game, Target};
use crate::game::entity::Entity;
use horizon_client::join_seq::residency::Kind;
use horizon_core::geometry::{Aabb, Vec3};

fn extents((lo, hi): ([f64; 3], [f64; 3])) -> Aabb {
    Aabb::new(
        Vec3::new(lo[0], lo[1], lo[2]),
        Vec3::new(hi[0], hi[1], hi[2]),
    )
}

/// `EntitySelectorParser.createAabb`, moved by the selector origin.
pub(super) fn selector_box(origin: [f64; 3], delta: [f64; 3]) -> Aabb {
    let lo = std::array::from_fn(|i| origin[i] + delta[i].min(0.0));
    let hi = std::array::from_fn(|i| origin[i] + (delta[i].max(0.0) + 1.0));
    extents((lo, hi))
}

impl Game<'_> {
    /// `Entity.getBoundingBox`: use each simulated kind's existing physical
    /// box. None means no authoritative box is modeled here yet; the selector
    /// retains its existing point fallback for those kinds. A listed kind is found through the resident
    /// table (`find_listed`), so a selector over every entity does not scan a whole list per candidate.
    pub(in crate::game) fn selector_target_bounds(&self, target: Target) -> Option<Aabb> {
        if let Some(left) = self.left_entity(target) {
            return left.bounds;
        }
        match target {
            Target::General(id) => self.general_row(id).map(Entity::bounds),
            Target::Player => self.player.as_ref().map(|p| p.bounds()),
            Target::Guest(conn) => self.command_guest(conn).map(|p| p.bounds()),
            Target::Hook(id) => self.fishing_hook_by_id(id).map(|(h, _)| h.bounds()),
            Target::DragonPart(id) => self
                .resident_dragon_part(id)
                .map(|(d, i)| d.part_geometry(i).1),
            Target::Mob(id) => self.mob_by_id(id).map(Entity::bounds),
            Target::Item(id) => self
                .find_listed(&self.dropped, Kind::Item, id, |e| e.id)
                .map(Entity::bounds),
            Target::Orb(id) => self
                .find_listed(&self.orbs, Kind::Orb, id, |e| e.id)
                .map(Entity::bounds),
            Target::Projectile(id) => self
                .find_listed(&self.creatures.projectiles, Kind::Projectile, id, |e| e.id)
                .map(Entity::bounds),
            Target::Stand(id) => self
                .find_listed(&self.armor_stands, Kind::Stand, id, |e| e.id)
                .map(Entity::bounds),
            Target::Boat(id) => self
                .find_listed(&self.boats, Kind::Boat, id, |e| e.id)
                .map(Entity::bounds),
            Target::Cart(id) => self
                .find_listed(&self.carts, Kind::Cart, id, |e| e.id)
                .map(Entity::bounds),
            Target::Tnt(id) => self
                .find_listed(&self.tnts, Kind::Tnt, id, |e| e.id)
                .map(Entity::bounds),
            Target::Falling(id) => self
                .find_listed(&self.falling, Kind::Falling, id, |e| e.id)
                .map(Entity::bounds),
            Target::Rocket(id) => self
                .find_listed(&self.rockets, Kind::Rocket, id, |e| e.id)
                .map(Entity::bounds),
            Target::Trident(id) => self
                .find_listed(&self.tridents, Kind::Trident, id, |e| e.id)
                .map(Entity::bounds),
            Target::Frame(id) => self
                .item_frames
                .iter()
                .find(|e| e.id == id)
                .map(|e| extents(e.bounds())),
            Target::Painting(id) => self
                .paintings
                .iter()
                .find(|e| e.id == id)
                .map(|e| extents(e.bounds())),
            Target::Cushion(id) => self
                .cushions
                .iter()
                .find(|e| e.id == id)
                .map(|e| extents(e.bounds())),
            Target::Crystal(id) => self
                .crystals
                .iter()
                .find(|e| e.id == id)
                .map(|e| e.bounds()),
            Target::Other(_)
            | Target::Fangs(_)
            | Target::Dragon(_)
            | Target::Spawner(_)
            | Target::Cloud(_) => None,
            // LeashFenceKnotEntity.recalculateBoundingBox, at the knot's centre.
            Target::Knot(id) => self.natural_knot(id).map(|fence| {
                let knot = horizon_client::mobs::leash::knot_state(fence);
                let (p, half) = (knot.position, knot.width / 2.0);
                Aabb::new(
                    Vec3::new(p.x - half, p.y, p.z - half),
                    Vec3::new(p.x + half, p.y + knot.height, p.z + half),
                )
            }),
        }
    }
}

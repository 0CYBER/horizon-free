//! Who casts an entity shadow (`EntityRenderer.extractShadow`): every entity
//! whose renderer has a shadow radius above 0, the living ones and the objects
//! Horizon keeps in their own lists. The quads are `horizon_client::shadows`.
use super::Game;
use glam::DVec3;
use horizon_client::shadows::{Caster, mob_casters, shadow_params};
use horizon_core::geometry::Vec3;

impl Game<'_> {
    /// `EntityRenderer.extractShadow`'s casters `alpha` into the tick: each at
    /// its render state's position (`EntityRenderer.extractRenderState`:
    /// `Mth.lerp(partialTicks, xOld, getX())`, also for a minecart drawn on its
    /// rail lerp) with its renderer's shadow radius and strength. Besides mobs,
    /// items, orbs and displays: `AbstractBoatRenderer` (0.8, rafts too),
    /// `AbstractMinecartRenderer` (0.7, every cart), `TntRenderer`,
    /// `FallingBlockRenderer`, `EndCrystalRenderer` and `EnderDragonRenderer`
    /// (0.5). The camera entity seen from its own eyes is never extracted
    /// (`LevelRenderer`), so it casts none, nor does an entity that isn't living whose
    /// `render_non_living_pre` was canceled.
    pub(in crate::game) fn entity_shadow_casters(
        &self,
        alpha: f64,
    ) -> impl Iterator<Item = Caster> + '_ {
        let lerp = move |p: Vec3, q: Vec3| DVec3::from_array(p.lerp(q, alpha).components());
        let item = shadow_params("minecraft:item");
        let items = self
            .dropped
            .iter()
            .filter(move |i| !self.render_canceled(i.id))
            .map(move |i| Caster::new(lerp(i.previous, i.position), item.0, item.1));
        let orb = shadow_params("minecraft:experience_orb");
        let orbs = self
            .orbs
            .iter()
            .filter(move |o| !self.render_canceled(o.id))
            .map(move |o| Caster::new(lerp(o.previous, o.position), orb.0, orb.1));
        let displays = self
            .text_displays
            .iter()
            .filter(move |(id, _)| !self.render_canceled(**id as u32))
            .filter_map(move |(_, d)| d.shadow(alpha))
            .map(|(pos, radius, strength)| Caster::new(pos, radius, strength));
        let object = move |id: u32, kind: &str, previous: Vec3, position: Vec3| {
            if self.hides_as_camera(id) || self.render_canceled(id) {
                return None;
            }
            let (radius, strength) = shadow_params(kind);
            Some(Caster::new(lerp(previous, position), radius, strength))
        };
        let boats = self
            .boats
            .iter()
            .filter_map(move |b| object(b.id, "minecraft:boat", b.previous, b.position));
        let carts = self
            .carts
            .iter()
            .filter_map(move |c| object(c.id, "minecraft:minecart", c.previous, c.position));
        let tnt = self
            .tnts
            .iter()
            .filter_map(move |t| object(t.id, "minecraft:tnt", t.previous, t.position));
        let falling = self
            .falling
            .iter()
            .filter_map(move |f| object(f.id, "minecraft:falling_block", f.previous, f.position));
        // An end crystal never moves itself (`EndCrystal.tick`).
        let crystals = self
            .crystals
            .iter()
            .filter_map(move |c| object(c.id, "minecraft:end_crystal", c.position, c.position));
        let dragons = self
            .dragon
            .iter()
            .filter_map(move |d| object(d.id, "minecraft:ender_dragon", d.previous, d.position));
        mob_casters(&self.mobs, alpha)
            .chain(items)
            .chain(orbs)
            .chain(displays)
            .chain(boats)
            .chain(carts)
            .chain(tnt)
            .chain(falling)
            .chain(crystals)
            .chain(dragons)
    }
}

#[cfg(test)]
mod tests {
    use super::super::boats::Boat;
    use super::super::minecarts::{CartKind, Minecart};
    use super::super::native_entity_refs::tests::with_game;
    use glam::DVec3;
    use horizon_core::geometry::Vec3;
    use horizon_core::position::BlockPos;

    /// The objects `AbstractBoatRenderer`, `AbstractMinecartRenderer`,
    /// `TntRenderer`, `FallingBlockRenderer`, `EndCrystalRenderer` and
    /// `EnderDragonRenderer` draw cast a shadow of their renderer's radius
    /// (0.8, 0.7 and 0.5) at full strength, halfway between their old and new
    /// position half a tick in.
    #[test]
    #[ignore = "daily"]
    fn boats_carts_tnt_falling_blocks_crystals_and_the_dragon_cast_shadows() {
        with_game(|game| {
            let mut boat = Boat::new(901, "bamboo".into(), Vec3::new(2.0, 64.0, 0.0), 0.0);
            boat.previous = Vec3::new(1.0, 64.0, 0.0);
            game.boats.push(boat);
            let mut cart = Minecart::new(902, CartKind::Tnt, Vec3::new(10.0, 64.0, 0.0));
            cart.previous = Vec3::new(10.0, 65.0, 0.0);
            game.carts.push(cart);
            let tnt_at = Vec3::new(20.0, 64.0, 0.0);
            game.tnts.push(crate::game::tnt::PrimedTnt {
                ticks: 0,
                attachment_lifetime: Default::default(),
                rotation: [0.0, 0.0],
                id: 903,
                position: tnt_at,
                previous: tnt_at,
                velocity: Vec3::ZERO,
                fuse: 400,
                on_ground: true,
                support: Default::default(),
                fall_distance: 0.0,
                stuck: Vec3::ZERO,
                in_water: false,
                owner: None,
                guest: None,
                primer: None,
                no_gravity: false,
                power: 4.0,
                used_portal: false,
                block_state: None,
                join: Default::default(),
                size_answer: None,
            });
            let sand = game
                .pack
                .assets
                .registry
                .default_state("minecraft:sand")
                .unwrap();
            game.falling.push(Box::new(crate::game::FallingBlock {
                on_ground: false,
                support: Default::default(),
                attachment_lifetime: Default::default(),
                rotation: [0.0; 2],
                join: Default::default(),
                id: 904,
                state: sand,
                start_pos: BlockPos::new(30, 70, 0),
                position: Vec3::new(30.5, 68.0, 0.5),
                previous: Vec3::new(30.5, 69.0, 0.5),
                velocity: Vec3::ZERO,
                age: 0,
                no_gravity: false,
                portal: Default::default(),
                drop_item: true,
                fall_distance: 0.0,
                stuck: Vec3::ZERO,
                touched_water: false,
                damage: Default::default(),
                saved: None,
                size_answer: None,
            }));
            game.crystals.push(crate::game::dragon::Crystal {
                attachment_lifetime: Default::default(),
                join: Default::default(),
                id: 905,
                position: Vec3::new(40.5, 64.0, 0.5),
                show_bottom: true,
                time: 0,
                beam: None,
                invulnerable: false,
                fire_ticks: 0,
                fall: (false, 0.0),
                motion: Vec3::ZERO,
                rotation: [0.0, 0.0],
            });
            let mut dragon = crate::game::dragon::Dragon::new(Vec3::new(50.0, 80.0, 0.0), 0.0, 0);
            dragon.id = 906;
            dragon.previous = Vec3::new(50.0, 82.0, 0.0);
            game.dragon.replace(dragon);

            let casters: Vec<_> = game.entity_shadow_casters(0.5).collect();
            for (pos, radius, what) in [
                (DVec3::new(1.5, 64.0, 0.0), 0.8, "raft"),
                (DVec3::new(10.0, 64.5, 0.0), 0.7, "tnt minecart"),
                (DVec3::new(20.0, 64.0, 0.0), 0.5, "primed tnt"),
                (DVec3::new(30.5, 68.5, 0.5), 0.5, "falling sand"),
                (DVec3::new(40.5, 64.0, 0.5), 0.5, "end crystal"),
                (DVec3::new(50.0, 81.0, 0.0), 0.5, "ender dragon"),
            ] {
                assert!(
                    casters.contains(&super::Caster::new(pos, radius, 1.0)),
                    "{what} casts a shadow of {radius} at {pos}: {casters:?}"
                );
            }
        });
    }
}

//! What a flying projectile asks of the world (`ProjectileWorld` for `ProjWorld`): block
//! contacts, collisions, fluids and the world border.
use super::*;

pub(crate) struct ProjWorld<'a, 'w> {
    pub(crate) w: &'a MobWorld<'w>,
    pub(crate) targets: &'a [(Who, Aabb)],
    /// The world border's [minX, minZ, maxX, maxZ], which stops the ray as a
    /// block would (`clipIncludingBorder`); None: no border.
    pub(crate) border: Option<[f64; 4]>,
}

impl ProjWorld<'_, '_> {
    /// `CollisionGetter.clipIncludingBorder` with the projectile's own collision
    /// context, and whether the hit is the border's.
    fn clip_to_border(
        &self,
        from: Vec3,
        to: Vec3,
        fall_distance: f64,
    ) -> (Option<(Vec3, [i32; 3], [i32; 3])>, bool) {
        let subject = Some(PowderSnowSubject::falling(fall_distance));
        let mut scene = SceneCollisions {
            world: self.w.world,
            binding: self.w.collision,
            subject,
        };
        let context = SceneCollisions::subject_context(subject, from.y);
        let r = traverse_blocks(from, to, 256, |p: BlockPos| {
            let state = self.w.world.block(p.x, p.y, p.z);
            if self.w.facts.is_air(state) {
                return None;
            }
            // ClipContext hands CollisionContext.of(projectile): scaffolding
            // is open for a projectile below it.
            let shape = self
                .w
                .collision
                .collision_shape_with_context(&mut scene, state, p, &context)
                .ok()?;
            shape.clip(from, to, p)
        });
        let hit = r.ok().flatten().map(|hit| {
            (
                hit.location,
                [hit.block.x, hit.block.y, hit.block.z],
                hit.direction.normal(),
            )
        });
        let end = hit.map_or(to, |h| h.0);
        match self
            .border
            .and_then(|bounds| border_stop(from, end, bounds))
        {
            Some(stop) => (Some(stop.hit()), true),
            None => (hit, false),
        }
    }
}

impl ProjectileWorld for ProjWorld<'_, '_> {
    fn below_world_y(&self) -> f64 {
        self.w.world.below_world_y()
    }
    fn above_world_top(&self, y: f64) -> bool {
        crate::game::wind::above_the_top(self.w.world.shape, y)
    }
    fn clip(&self, from: Vec3, to: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])> {
        self.clip_with_border_flag(from, to).0
    }
    fn clip_falling(
        &self,
        from: Vec3,
        to: Vec3,
        fall_distance: f64,
    ) -> (Option<(Vec3, [i32; 3], [i32; 3])>, bool) {
        self.clip_to_border(from, to, fall_distance)
    }
    fn clip_with_border_flag(
        &self,
        from: Vec3,
        to: Vec3,
    ) -> (Option<(Vec3, [i32; 3], [i32; 3])>, bool) {
        self.clip_to_border(from, to, 0.0)
    }
    /// Entity.updateFluidInteraction over the projectile's box, not the
    /// block at its feet (#3072).
    fn in_water(&self, bounds: Aabb) -> bool {
        self.w.fluids(bounds, bounds.max_position().y).in_water
    }
    fn crossed_water(&self, from: Vec3, to: Vec3, bounds_at_end: Aabb) -> bool {
        use horizon_world::fluid::FluidKind;

        let water = |state| {
            self.w
                .fluid_tables
                .fluid(state)
                .kind()
                .same_family(FluidKind::Water)
        };
        let movement = to.subtract(from);
        let bounds_at_start = bounds_at_end.move_by(from.subtract(to));
        let swept = bounds_at_start.union_bounds(bounds_at_end);
        let floor = |p: Vec3| p.components().map(horizon_core::jmath::floor_i32);
        let lo = floor(swept.min_position());
        let hi = floor(swept.max_position());
        let one_column = (lo[0] >> 4, lo[2] >> 4) == (hi[0] >> 4, hi[2] >> 4);
        if one_column && !self.w.world.may_hold(lo, hi, water) {
            return false;
        }
        let lookup = |p: BlockPos| self.w.fluid_tables.fluid(self.w.world.block(p.x, p.y, p.z));
        let eps = f64::from(1.0e-5_f32);
        let deflated = bounds_at_end.deflate(Vec3::new(eps, eps, eps));
        horizon_client::projectiles::swept_cells(from, to, deflated)
            .into_iter()
            .any(|p| {
                let fluid = lookup(p);
                if !fluid.kind().same_family(FluidKind::Water) {
                    return false;
                }
                // `Entity.collidedWithFluid`: sweep against the fluid's own height.
                let above = lookup(BlockPos::new(p.x, p.y.wrapping_add(1), p.z));
                let height = if fluid.kind().same_family(above.kind()) {
                    1.0
                } else {
                    fluid.own_height()
                };
                let at = Vec3::from_block(p);
                let shape = Aabb::new(at, at.add_vector(Vec3::new(1.0, f64::from(height), 1.0)));
                bounds_at_start.collided_along_vector(movement, &[shape])
            })
    }
    fn in_lava(&self, bounds: Aabb) -> bool {
        self.w.fluids(bounds, bounds.max_position().y).in_lava
    }
    fn pushed_by_currents(&self, bounds: Aabb, velocity: Vec3) -> Vec3 {
        self.w.pushed_by_currents(bounds, velocity)
    }
    fn targets(&self) -> &[(Who, Aabb)] {
        self.targets
    }
    fn has_chunk_at(&self, p: [i32; 3]) -> bool {
        self.w.world.loaded(p[0], p[2])
    }

    /// `BaseFireBlock.entityInside` for a thrown projectile: fire and soul
    /// fire set it alight for 160 ticks.
    fn ignites(&self, p: [i32; 3]) -> bool {
        let state = self.w.world.block(p[0], p[1], p[2]);
        matches!(
            &*self.w.facts.get(state).name,
            "minecraft:fire" | "minecraft:soul_fire"
        )
    }
    fn empty(&self, p: [i32; 3]) -> bool {
        self.w.facts.is_air(self.w.world.block(p[0], p[1], p[2]))
    }
    fn inside_collision(&self, at: Vec3) -> bool {
        let p = BlockPos::containing(at);
        let state = self.w.world.block(p.x, p.y, p.z);
        if self.w.facts.is_air(state) {
            return false;
        }
        let mut scene = SceneCollisions {
            world: self.w.world,
            binding: self.w.collision,
            subject: None,
        };
        let origin = Vec3::new(f64::from(p.x), f64::from(p.y), f64::from(p.z));
        self.w
            .collision
            .collision_shape(&mut scene, state, [p.x, p.y, p.z])
            .is_ok_and(|s| s.boxes().iter().any(|b| b.move_by(origin).contains(at)))
    }
    /// `WebBlock.entityInside` and `PowderSnowBlock.entityInside`.
    fn stuck_speed(&self, p: [i32; 3]) -> Option<Vec3> {
        horizon_client::projectiles::stuck_speed_of(
            &self.w.facts.get(self.w.world.block(p[0], p[1], p[2])).name,
        )
    }
    fn stuck_in(&self, p: BlockPos, fall_distance: f64, start: Aabb, movement: Vec3) -> bool {
        let name = &*self.w.facts.get(self.w.world.block(p.x, p.y, p.z)).name;
        horizon_client::projectiles::stuck_speed_of(name).is_some()
            && (name != "minecraft:powder_snow"
                || horizon_client::falling_block::enters_powder_snow(
                    p,
                    fall_distance,
                    start,
                    movement,
                ))
    }
    fn put_out_by(
        &self,
        from: Vec3,
        to: Vec3,
        bounds: Aabb,
        fall_distance: f64,
        reset_at: Option<BlockPos>,
    ) -> Vec<BlockPos> {
        let block = |p: BlockPos| self.w.registry.state(self.w.world.block(p.x, p.y, p.z));
        horizon_client::block_contact::put_out_by(from, to, bounds, fall_distance, reset_at, block)
    }
    fn honey(&self, p: [i32; 3]) -> bool {
        &*self.w.facts.get(self.w.world.block(p[0], p[1], p[2])).name == "minecraft:honey_block"
    }
    fn bubble_column(&self, p: [i32; 3]) -> Option<(bool, bool)> {
        horizon_client::motion::bubble_column_at(
            self.w.world,
            self.w.registry,
            self.w.facts,
            self.w.collision,
            BlockPos::new(p[0], p[1], p[2]),
        )
        .map(|c| (c.drag, c.surface))
    }
    fn can_stand_on(&self, p: [i32; 3], entity_y: f64) -> bool {
        horizon_client::collisions::projectile_can_stand_on(
            self.w.world,
            self.w.collision,
            BlockPos::new(p[0], p[1], p[2]),
            entity_y,
        )
    }
}

impl Game<'_> {
    /// `Entity.getTeam` of a player a projectile can name: the host under
    /// `Who::Player`, a guest under its entity id. `None` for a mob, which
    /// `AbstractArrow.canHitEntity` does not team-check.
    fn player_team_of(&self, who: Who) -> Option<Option<&horizon_client::scoreboard::Team>> {
        match who {
            Who::Player => Some(self.player_team()),
            Who::Mob(id) => self
                .lan
                .as_ref()
                .and_then(|h| h.hub.guests.find_entity(id as i32, |_| true))
                .map(|g| self.score.board.players_team(&g.name)),
        }
    }
}

impl horizon_client::arrows::CanHarmPlayer for Game<'_> {
    /// `owner.canHarmPlayer(target)`, which a server player answers as
    /// `ServerPlayer.canHarmPlayer`: the `pvp` game rule is on and the
    /// shooter's team lets it hurt the target. Only an arrow whose owner and
    /// target are both players reads the rule; a mob on the shooter's team is
    /// still a target.
    fn can_harm_player(&self, owner: Option<Who>, who: Who) -> bool {
        let Some(owner) = owner else {
            return true;
        };
        let (Some(owner_team), Some(target_team)) =
            (self.player_team_of(owner), self.player_team_of(who))
        else {
            return true;
        };
        self.player_may_harm(owner_team, target_team)
    }
}

#[cfg(test)]
mod can_harm_player_tests {
    use super::*;
    use crate::game::game_tests::tests::server_game;
    use horizon_client::arrows::CanHarmPlayer;
    use horizon_client::gamerules::Value;

    /// `ServerPlayer.canHarmPlayer` reads the `pvp` game rule: with it off, a
    /// player's arrow passes through a player (here the shooter itself, once
    /// the arrow has left it).
    #[test]
    #[ignore = "daily"]
    fn an_arrow_between_players_follows_the_pvp_rule() {
        let mut resources = None;
        let mut game = server_game(&mut resources);
        assert!(game.ui.rules.set("pvp", Value::Bool(false)));
        assert!(!game.can_harm_player(Some(Who::Player), Who::Player));
        assert!(game.ui.rules.set("pvp", Value::Bool(true)));
        assert!(game.can_harm_player(Some(Who::Player), Who::Player));
    }
}

//! Random position sampling (`DefaultRandomPos`, `LandRandomPos`, `AirAndWaterRandomPos`,
//! `HoverRandomPos`, and `RandomPos`).
use super::*;

/// RandomPos.moveUpToAboveSolid: out of the solid blocks, then up to
/// `above` more blocks of air.
fn move_up_to_above_solid(w: &MobWorld, mut p: [i32; 3], above: i32) -> [i32; 3] {
    if !w.solid(p[0], p[1], p[2]) {
        return p;
    }
    p[1] += 1;
    while p[1] < w.world.top_y() && w.solid(p[0], p[1], p[2]) {
        p[1] += 1;
    }
    let first = p[1];
    while p[1] < w.world.top_y() && p[1] - first < above {
        p[1] += 1;
        if w.solid(p[0], p[1], p[2]) {
            p[1] -= 1;
            break;
        }
    }
    p
}

impl Mob {
    /// PathfinderMob.getWalkTargetValue.
    pub fn walk_target_value(&self, w: &MobWorld, p: [i32; 3]) -> f32 {
        super::super::ai::walk_target_value(self, w, p)
    }
    fn random_direction(&mut self, h: i32, v: i32) -> [i32; 3] {
        let x = self.random.next_int_bound(2 * h + 1).unwrap_or(0) - h;
        let y = self.random.next_int_bound(2 * v + 1).unwrap_or(0) - v;
        let z = self.random.next_int_bound(2 * h + 1).unwrap_or(0) - h;
        [x, y, z]
    }
    fn random_direction_within(
        &mut self,
        min: f64,
        max: f64,
        v: i32,
        fly_height: i32,
        xd: f64,
        zd: f64,
        max_rad: f64,
    ) -> Option<[i32; 3]> {
        let center =
            horizon_core::geometry::trig::atan2(zd, xd) - f64::from(std::f32::consts::FRAC_PI_2);
        let yrad = center + f64::from(2.0 * self.random.next_float() - 1.0) * max_rad;
        let dist = (min + self.random.next_double().sqrt() * (max - min))
            * f64::from(std::f32::consts::SQRT_2);
        let xt = -dist * jmath::sin(yrad);
        let zt = dist * jmath::cos(yrad);
        if xt.abs() > max || zt.abs() > max {
            return None;
        }
        let yt = self.random.next_int_bound(2 * v + 1).unwrap_or(0) - v + fly_height;
        Some([xt.floor() as i32, yt, zt.floor() as i32])
    }
    /// RandomPos.generateRandomPosTowardDirection: a mob with a home leans
    /// half the distance back toward it.
    fn toward(&mut self, h: f64, d: [i32; 3]) -> [i32; 3] {
        let (mut xt, mut zt) = (f64::from(d[0]), f64::from(d[2]));
        if let Some((c, _)) = self.ai.home
            && h > 1.0
        {
            if self.position.x > f64::from(c[0]) {
                xt -= self.random.next_double() * h / 2.0;
            } else {
                xt += self.random.next_double() * h / 2.0;
            }
            if self.position.z > f64::from(c[2]) {
                zt -= self.random.next_double() * h / 2.0;
            } else {
                zt += self.random.next_double() * h / 2.0;
            }
        }
        [
            (xt + self.position.x).floor() as i32,
            (f64::from(d[1]) + self.position.y).floor() as i32,
            (zt + self.position.z).floor() as i32,
        ]
    }
    /// `GoalUtils.isRestricted(mobRestricted(mob, h), mob, pos)`: a mob
    /// near its home keeps the positions it picks within it.
    pub fn restricted(&self, h: f64, p: [i32; 3]) -> bool {
        let Some((c, r)) = self.ai.home else {
            return false;
        };
        let near = {
            let d = |i: usize, v: f64| f64::from(c[i]) + 0.5 - v;
            let (x, y, z) = (
                d(0, self.position.x),
                d(1, self.position.y),
                d(2, self.position.z),
            );
            let reach = f64::from(r) + h + 1.0;
            x * x + y * y + z * z < reach * reach
        };
        near && !within_home(c, r, p)
    }
    fn default_check(&self, w: &MobWorld, h: f64, p: [i32; 3]) -> bool {
        if p[1] < w.world.bottom_y()
            || p[1] >= w.world.top_y()
            || self.restricted(h, p)
            || !self.stable_destination(w, p)
        {
            return false;
        }
        let state = w.world.block(p[0], p[1], p[2]);
        self.malus(w.path_type_static_with_state(p[0], p[1], p[2], state)) == 0.0
    }
    /// Ten attempts at a random spot, the best walk-target value winning.
    /// `generate` makes each attempt (its RNG draws, in vanilla's order);
    /// `validate` reads the blocks for it. Once a candidate reaches the
    /// mob's walk-target ceiling no later candidate can beat it — a tie
    /// keeps the earlier spot — so when `skip_after_ceiling` holds the
    /// remaining attempts only generate: the same draws, no block reads.
    /// A `validate` that draws between its checks (the hover height) must
    /// pass `false`, so its attempts still draw as vanilla's do.
    fn pick_best(
        &mut self,
        w: &MobWorld,
        mut generate: impl FnMut(&mut Self) -> Option<[i32; 3]>,
        mut validate: impl FnMut(&mut Self, &MobWorld, [i32; 3]) -> Option<[i32; 3]>,
        skip_after_ceiling: bool,
    ) -> Option<[f64; 3]> {
        let ceiling = if skip_after_ceiling {
            f64::from(super::super::ai::walk_target_ceiling(self, w).unwrap_or(f32::INFINITY))
        } else {
            f64::INFINITY
        };
        let mut best: Option<[i32; 3]> = None;
        let mut best_weight = f64::NEG_INFINITY;
        for _ in 0..10 {
            let raw = generate(self);
            if best_weight >= ceiling {
                continue;
            }
            let Some(p) = raw.and_then(|r| validate(self, w, r)) else {
                continue;
            };
            let v = f64::from(self.walk_target_value(w, p));
            if v > best_weight {
                best_weight = v;
                best = Some(p);
            }
        }
        best.map(|p| {
            [
                f64::from(p[0]) + 0.5,
                f64::from(p[1]),
                f64::from(p[2]) + 0.5,
            ]
        })
    }
    /// DefaultRandomPos.getPos
    pub fn default_random_pos(&mut self, w: &MobWorld, h: i32, v: i32) -> Option<[f64; 3]> {
        self.pick_best(
            w,
            |m| {
                let d = m.random_direction(h, v);
                Some(m.toward(f64::from(h), d))
            },
            |m, w, p| m.default_check(w, f64::from(h), p).then_some(p),
            true,
        )
    }
    /// DefaultRandomPos.getPosAway
    pub fn default_random_pos_away(
        &mut self,
        w: &MobWorld,
        h: i32,
        v: i32,
        away: [f64; 3],
    ) -> Option<[f64; 3]> {
        let (xd, zd) = (self.position.x - away[0], self.position.z - away[2]);
        self.pick_best(
            w,
            |m| {
                let d = m.random_direction_within(
                    0.0,
                    f64::from(h),
                    v,
                    0,
                    xd,
                    zd,
                    std::f64::consts::FRAC_PI_2,
                )?;
                Some(m.toward(f64::from(h), d))
            },
            |m, w, p| m.default_check(w, f64::from(h), p).then_some(p),
            true,
        )
    }
    /// DefaultRandomPos.getPosTowards
    pub fn default_random_pos_towards(
        &mut self,
        w: &MobWorld,
        h: i32,
        v: i32,
        to: [f64; 3],
        max_rad: f64,
    ) -> Option<[f64; 3]> {
        let (xd, zd) = (to[0] - self.position.x, to[2] - self.position.z);
        self.pick_best(
            w,
            |m| {
                let d = m.random_direction_within(0.0, f64::from(h), v, 0, xd, zd, max_rad)?;
                Some(m.toward(f64::from(h), d))
            },
            |m, w, p| m.default_check(w, f64::from(h), p).then_some(p),
            true,
        )
    }
    fn land_up_out_of_solid(&self, w: &MobWorld, mut p: [i32; 3]) -> Option<[i32; 3]> {
        // The state at each stepped cell is fetched once and kept: the cell
        // the climb stops on answers the water and malus checks below.
        let mut state = w.world.block(p[0], p[1], p[2]);
        if w.data.state(state).flags & super::super::data::SOLID != 0 {
            p[1] += 1;
            state = w.world.block(p[0], p[1], p[2]);
            while p[1] < w.world.top_y()
                && w.data.state(state).flags & super::super::data::SOLID != 0
            {
                p[1] += 1;
                state = w.world.block(p[0], p[1], p[2]);
            }
        }
        let water = w.facts.get(state).fluid == crate::blocks::Fluid::Water;
        (!water && self.malus(w.path_type_static_with_state(p[0], p[1], p[2], state)) == 0.0)
            .then_some(p)
    }
    /// Where the mob stands and looks (`getViewVector(1)`: its head's pitch and yaw), as a
    /// hit's [`crate::health::Victim`].
    pub fn victim(&self) -> crate::health::Victim {
        let view = horizon_world::view_direction::view_vector(self.head_pitch, self.head_yaw);
        crate::health::Victim {
            position: [self.position.x, self.position.y, self.position.z],
            view: [view.x, view.y, view.z],
        }
    }
    /// `Entity.getViewVector(0)`: `calculateViewVector(xRotO, yHeadRotO)`.
    pub fn view_vector(&self) -> [f64; 3] {
        use horizon_core::geometry::trig::Mth;
        let to_rad = std::f32::consts::PI / 180.0;
        let x = self.previous_head_pitch * to_rad;
        // LivingEntity.getViewYRot(0): the head's yaw of the last tick.
        let y = -self.previous_head_yaw * to_rad;
        let (y_cos, y_sin, x_cos, x_sin) = (y.mcos(), y.msin(), x.mcos(), x.msin());
        [
            f64::from(y_sin * x_cos),
            f64::from(-x_sin),
            f64::from(y_cos * x_cos),
        ]
    }
    /// `Entity.getLookAngle`: `calculateViewVector(xRot, yRot)`, the facing
    /// of the body (`getHeadLookAngle` is the one with the head's yaw).
    pub fn look_angle(&self) -> [f64; 3] {
        use horizon_core::geometry::trig::Mth;
        let to_rad = std::f32::consts::PI / 180.0;
        let x = self.head_pitch * to_rad;
        let y = -self.yaw * to_rad;
        let (y_cos, y_sin, x_cos, x_sin) = (y.mcos(), y.msin(), x.mcos(), x.msin());
        [
            f64::from(y_sin * x_cos),
            f64::from(-x_sin),
            f64::from(y_cos * x_cos),
        ]
    }
    /// AirAndWaterRandomPos.getPos: within the radians of a direction, kept
    /// near home, moved up out of solid blocks and free of path maluses.
    pub fn air_and_water_random_pos(
        &mut self,
        w: &MobWorld,
        h: i32,
        v: i32,
        fly_height: i32,
        xd: f64,
        zd: f64,
    ) -> Option<[f64; 3]> {
        // Every caller passes `(float) (Math.PI / 2)`.
        let max_rad = f64::from(std::f32::consts::FRAC_PI_2);
        self.pick_best(
            w,
            |m| {
                let d =
                    m.random_direction_within(0.0, f64::from(h), v, fly_height, xd, zd, max_rad)?;
                Some(m.toward(f64::from(h), d))
            },
            |m, w, p| m.air_and_water_validate(w, h, p),
            true,
        )
    }
    /// AirAndWaterRandomPos.generateRandomPos's checks on a generated spot:
    /// inside the build height, within home, moved up out of solid blocks
    /// and free of path maluses. The state of the cell the climb stops on
    /// answers the malus check, fetched once.
    fn air_and_water_validate(
        &mut self,
        w: &MobWorld,
        h: i32,
        mut p: [i32; 3],
    ) -> Option<[i32; 3]> {
        if p[1] < w.world.bottom_y() || p[1] >= w.world.top_y() || self.restricted(f64::from(h), p)
        {
            return None;
        }
        // RandomPos.moveUpOutOfSolid
        let mut state = w.world.block(p[0], p[1], p[2]);
        if w.data.state(state).flags & super::super::data::SOLID != 0 {
            p[1] += 1;
            state = w.world.block(p[0], p[1], p[2]);
            while p[1] < w.world.top_y()
                && w.data.state(state).flags & super::super::data::SOLID != 0
            {
                p[1] += 1;
                state = w.world.block(p[0], p[1], p[2]);
            }
        }
        (self.malus(w.path_type_static_with_state(p[0], p[1], p[2], state)) == 0.0).then_some(p)
    }
    /// AirRandomPos.getPosTowards: an AirAndWaterRandomPos towards a point,
    /// out of water.
    pub fn air_random_pos_towards(
        &mut self,
        w: &MobWorld,
        h: i32,
        v: i32,
        fly_height: i32,
        to: [f64; 3],
        max_rad: f64,
    ) -> Option<[f64; 3]> {
        let (xd, zd) = (to[0] - self.position.x, to[2] - self.position.z);
        self.pick_best(
            w,
            |m| {
                let d =
                    m.random_direction_within(0.0, f64::from(h), v, fly_height, xd, zd, max_rad)?;
                Some(m.toward(f64::from(h), d))
            },
            |m, w, p| {
                let p = m.air_and_water_validate(w, h, p)?;
                (w.fluid(p[0], p[1], p[2]) != crate::blocks::Fluid::Water).then_some(p)
            },
            true,
        )
    }
    /// HoverRandomPos.getPos: a stable spot within the radians of a
    /// direction, raised a random `hover_min..=hover_max` blocks above the
    /// solid ground it is in, out of water and free of path maluses.
    pub fn hover_random_pos(
        &mut self,
        w: &MobWorld,
        h: i32,
        v: i32,
        xd: f64,
        zd: f64,
        max_rad: f64,
        hover_max: i32,
        hover_min: i32,
    ) -> Option<[f64; 3]> {
        // No ceiling skip: the height draw sits between this validate's
        // checks, so every attempt must validate — and draw — as vanilla's.
        self.pick_best(
            w,
            |m| {
                let d = m.random_direction_within(0.0, f64::from(h), v, 0, xd, zd, max_rad)?;
                // LandRandomPos.generateRandomPosTowardDirection
                Some(m.toward(f64::from(h), d))
            },
            |m, w, p| {
                if p[1] < w.world.bottom_y()
                    || p[1] >= w.world.top_y()
                    || m.restricted(f64::from(h), p)
                    || !m.stable_destination(w, p)
                {
                    return None;
                }
                let above = m
                    .random
                    .next_int_bound(hover_max - hover_min + 1)
                    .unwrap_or(0)
                    + hover_min;
                let p = move_up_to_above_solid(w, p, above);
                let water = w.fluid(p[0], p[1], p[2]) == crate::blocks::Fluid::Water;
                (!water && m.malus(w.path_type_static(p[0], p[1], p[2])) == 0.0).then_some(p)
            },
            false,
        )
    }
    /// `WaterAvoidingRandomFlyingGoal.getPosition`: a hover spot ahead, else
    /// any air or water spot ahead.
    pub fn flying_stroll_pos(&mut self, w: &MobWorld) -> Option<[f64; 3]> {
        let [xd, _, zd] = self.view_vector();
        let max_rad = f64::from(std::f32::consts::FRAC_PI_2);
        self.hover_random_pos(w, 8, 7, xd, zd, max_rad, 3, 1)
            .or_else(|| self.air_and_water_random_pos(w, 8, 4, -2, xd, zd))
    }
    /// LandRandomPos.getPos
    pub fn land_random_pos(&mut self, w: &MobWorld, h: i32, v: i32) -> Option<[f64; 3]> {
        self.pick_best(
            w,
            |m| {
                let d = m.random_direction(h, v);
                Some(m.toward(f64::from(h), d))
            },
            |m, w, p| {
                if p[1] < w.world.bottom_y()
                    || p[1] >= w.world.top_y()
                    || m.restricted(f64::from(h), p)
                    || !m.stable_destination(w, p)
                {
                    return None;
                }
                m.land_up_out_of_solid(w, p)
            },
            true,
        )
    }
    /// LandRandomPos.getPos(mob, h, v, scorer): the best of ten by `score`.
    pub fn land_random_pos_scored(
        &mut self,
        w: &MobWorld,
        h: i32,
        v: i32,
        score: impl Fn([i32; 3]) -> f64,
    ) -> Option<[f64; 3]> {
        let mut best: Option<[i32; 3]> = None;
        let mut best_weight = f64::NEG_INFINITY;
        for _ in 0..10 {
            let d = self.random_direction(h, v);
            let p = self.toward(f64::from(h), d);
            if p[1] < w.world.bottom_y()
                || p[1] >= w.world.top_y()
                || self.restricted(f64::from(h), p)
                || !self.stable_destination(w, p)
            {
                continue;
            }
            if let Some(p) = self.land_up_out_of_solid(w, p) {
                let v = score(p);
                if v > best_weight {
                    best_weight = v;
                    best = Some(p);
                }
            }
        }
        best.map(|p| {
            [
                f64::from(p[0]) + 0.5,
                f64::from(p[1]),
                f64::from(p[2]) + 0.5,
            ]
        })
    }
    /// `LandRandomPos.getPosAway`: a spot away from `away`, the best of ten tries.
    pub fn land_random_pos_away(
        &mut self,
        w: &MobWorld,
        h: i32,
        v: i32,
        away: [f64; 3],
    ) -> Option<[f64; 3]> {
        self.land_random_pos_away_between(w, 0.0, f64::from(h), v, away)
    }
    /// `LandRandomPos.getPosAway(mob, minHorizontalDist, maxHorizontalDist, verticalDist, avoidPos)`.
    pub fn land_random_pos_away_between(
        &mut self,
        w: &MobWorld,
        min_h: f64,
        max_h: f64,
        v: i32,
        away: [f64; 3],
    ) -> Option<[f64; 3]> {
        let (mut xd, mut zd) = (self.position.x - away[0], self.position.z - away[2]);
        if xd == 0.0 && zd == 0.0 {
            xd = self.random.next_double() - 0.5;
            zd = self.random.next_double() - 0.5;
        }
        self.land_pos_in_direction(w, min_h, max_h, v, xd, zd)
    }
    /// `LandRandomPos.getPosTowards`: a spot within a quarter turn of the
    /// way to `to`, the best of ten tries.
    pub fn land_random_pos_towards(
        &mut self,
        w: &MobWorld,
        h: i32,
        v: i32,
        to: [f64; 3],
    ) -> Option<[f64; 3]> {
        let (xd, zd) = (to[0] - self.position.x, to[2] - self.position.z);
        self.land_pos_in_direction(w, 0.0, f64::from(h), v, xd, zd)
    }
    /// `LandRandomPos.getPosInDirection`: ten tries within a quarter turn
    /// (`(float) (Math.PI / 2)`) of the direction `(xd, zd)`.
    fn land_pos_in_direction(
        &mut self,
        w: &MobWorld,
        min_h: f64,
        max_h: f64,
        v: i32,
        xd: f64,
        zd: f64,
    ) -> Option<[f64; 3]> {
        self.pick_best(
            w,
            |m| {
                let d = m.random_direction_within(
                    min_h,
                    max_h,
                    v,
                    0,
                    xd,
                    zd,
                    f64::from(std::f32::consts::FRAC_PI_2),
                )?;
                Some(m.toward(max_h, d))
            },
            |m, w, p| {
                if p[1] < w.world.bottom_y()
                    || p[1] >= w.world.top_y()
                    || m.restricted(max_h, p)
                    || !m.stable_destination(w, p)
                {
                    return None;
                }
                m.land_up_out_of_solid(w, p)
            },
            true,
        )
    }
}

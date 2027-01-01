// Ender dragon pathing, flight phases, body motion, contacts, and wing knockback.

/// `Mth.wrapDegrees(float)`: Java's `%` (truncating, as Rust's), then one step of 360.
fn wrap(d: f32) -> f32 {
    let mut r = d % 360.0;
    if r >= 180.0 {
        r -= 360.0;
    }
    if r < -180.0 {
        r += 360.0;
    }
    r
}
/// `Mth.wrapDegrees(double)`.
pub(super) fn wrap64(d: f64) -> f64 {
    let mut r = d % 360.0;
    if r >= 180.0 {
        r -= 360.0;
    }
    if r < -180.0 {
        r += 360.0;
    }
    r
}
/// The `x`/`z` of node `i` in `findClosestNode`: the float angle widened to a
/// double for `Mth.cos`/`Mth.sin`, whose table rounds differently from `cosf`.
fn dragon_node_column(i: usize) -> (i32, i32) {
    let (r, step, base) = if i < 12 {
        (60.0f32, std::f32::consts::PI / 12.0, i)
    } else if i < 20 {
        (40.0, std::f32::consts::PI / 8.0, i - 12)
    } else {
        (20.0, std::f32::consts::PI / 4.0, i - 20)
    };
    let a = 2.0 * (-std::f32::consts::PI + step * base as f32);
    (
        (r * trig::cos(f64::from(a))).floor() as i32,
        (r * trig::sin(f64::from(a))).floor() as i32,
    )
}

impl Game<'_> {
    /// The 24 nodes (`findClosestNode` builds them on first use).
    fn dragon_nodes(&mut self) -> [[i32; 3]; 24] {
        if let Some(n) = self.dragon.as_ref().and_then(|d| d.nodes) {
            return n;
        }
        let mut nodes = [[0; 3]; 24];
        for (i, node) in nodes.iter_mut().enumerate() {
            let (x, z) = dragon_node_column(i);
            let add = if (12..20).contains(&i) { 15 } else { 5 };
            let y = (self.motion_blocking_no_leaves(x, z) + add).max(73);
            *node = [x, y, z];
        }
        if let Some(d) = self.dragon.as_mut() {
            d.nodes = Some(nodes);
        }
        nodes
    }
    /// `getHeightmapPos(MOTION_BLOCKING_NO_LEAVES)`.
    pub(super) fn motion_blocking_no_leaves(&self, x: i32, z: i32) -> i32 {
        use horizon_world::{heightmap::HeightmapType, worldgen::terrain::TerrainBlockStates};
        let properties = &self.pack.assets.properties;
        (self.world.bottom_y()..self.world.top_y())
            .rev()
            .find(|&y| {
                HeightmapType::MotionBlockingNoLeaves
                    .is_opaque(properties.heightmap_state(self.world.block(x, y, z)))
            })
            .map_or(self.world.bottom_y(), |y| y + 1)
    }
    fn podium_top(&self) -> Vec3 {
        Vec3::new(0.5, f64::from(self.motion_blocking_no_leaves(0, 0)), 0.5)
    }
    /// `EnderDragon.getDragonFight().aliveCrystals()`: the fight's crystal
    /// count for the fight's own dragon, `None` for any other dragon (its
    /// `dragonFight` is null).
    fn own_fight_crystals(&mut self) -> Option<i32> {
        self.is_fight_dragon().then_some(self.fight.alive_crystals)
    }
    /// `EnderDragon.findClosestNode(x, y, z)`: only the middle and inner
    /// rings unless this is the fight's dragon and crystals still stand.
    fn closest_node(&mut self, x: f64, y: f64, z: f64) -> usize {
        let nodes = self.dragon_nodes();
        let start = if self.own_fight_crystals().is_none_or(|c| c == 0) {
            12
        } else {
            0
        };
        let p = [x, y, z].map(jmath::floor_i32);
        let mut best = (10_000.0f32, 0);
        for (i, n) in nodes.iter().enumerate().skip(start) {
            let d = ((n[0] - p[0]).pow(2) + (n[1] - p[1]).pow(2) + (n[2] - p[2]).pow(2)) as f32;
            if d < best.0 {
                best = (d, i);
            }
        }
        best.1
    }
    /// `findPath` (A* over the adjacency masks), optionally ending at `last`.
    fn dragon_path(&mut self, from: usize, to: usize, last: Option<[i32; 3]>) -> Option<Path> {
        let nodes = self.dragon_nodes();
        let min = if self.own_fight_crystals().is_none_or(|c| c == 0) {
            12
        } else {
            0
        };
        path::find_dragon_path(&nodes, min, from, to, last)
    }
    fn next_target(&mut self, path: &mut Option<PathBox>) -> Option<Vec3> {
        let p = path.as_mut()?;
        if p.0.done() {
            return None;
        }
        let c = p.0.next_pos();
        p.0.advance();
        let d = self.dragon.as_mut()?;
        let y = loop {
            let y = f64::from(c[1]) + f64::from(d.random.next_float() * 20.0);
            if y >= f64::from(c[1]) {
                break y;
            }
        };
        Some(Vec3::new(f64::from(c[0]), y, f64::from(c[2])))
    }
    /// `DragonHoldingPatternPhase.findNewTarget` (`holding`) and
    /// `DragonStrafePlayerPhase.findNewTarget`: the next node around a ring.
    /// The fight's dragon aims at the outer (pillar) ring while crystals
    /// stand; in the holding pattern it does even with none left (vanilla
    /// tests `aliveCrystals() >= 0` there, `> 0` in strafe), and then
    /// `findPath` can't reach the node: it stops at the reachable node
    /// nearest it, or gives no path when that is where the dragon is. Any
    /// other dragon keeps to the middle ring.
    fn ring_path(&mut self, clockwise: &mut bool, holding: bool) -> Option<Path> {
        let d = self.dragon.as_mut()?;
        let flip = d.random.next_int_bound(8).unwrap_or(1) == 0;
        let current = {
            let p = d.position;
            self.closest_node(p.x, p.y, p.z)
        };
        let mut target = current as i32;
        if flip {
            *clockwise = !*clockwise;
            target += 6;
        }
        target += if *clockwise { 1 } else { -1 };
        let outer = self
            .own_fight_crystals()
            .is_some_and(|c| if holding { c >= 0 } else { c > 0 });
        if outer {
            target = target.rem_euclid(12);
        } else {
            target = ((target - 12) & 7) + 12;
        }
        let mut path = self.dragon_path(current, target as usize, None)?;
        path.advance();
        Some(path)
    }
    /// `DragonStrafePlayerPhase.setTarget`: a path to the player at `p`.
    fn strafe_begin(&mut self, p: Vec3) {
        let Some(d) = self.dragon.as_ref() else {
            return;
        };
        let dp = d.position;
        let current = self.closest_node(dp.x, dp.y, dp.z);
        let target = self.closest_node(p.x, p.y, p.z);
        let (fx, fz) = (p.x.floor() as i32, p.z.floor() as i32);
        let sd = Vec3::new(f64::from(fx), dp.y, f64::from(fz))
            .subtract(dp)
            .horizontal_distance();
        let ho = (f64::from(0.4_f32) + sd / 80.0 - 1.0).min(10.0);
        let last = [fx, (p.y + ho).floor() as i32, fz];
        let mut path = self.dragon_path(current, target, Some(last));
        if let Some(path) = path.as_mut() {
            path.advance();
        }
        let mut boxed = path.map(PathBox);
        let target = self.next_target(&mut boxed);
        if let Some(Dragon {
            phase: Phase::Strafe {
                path, target: t, ..
            },
            ..
        }) = self.dragon.as_mut()
        {
            *path = boxed;
            *t = target;
        }
    }
    /// One phase server tick (`doServerTick`).
    fn tick_phase(&mut self) {
        let players = self.fight_players();
        // A crystal destroyed since: strafe the player it named.
        if let Some(d) = self.dragon.as_mut()
            && let Some(who) = d.strafe_request.take()
            && matches!(d.phase, Phase::Holding { .. })
        {
            let target = players.iter().find(|p| p.who == who).copied();
            if let Some(t) = target
                && self.change_dragon_phase(Phase::Strafe {
                    charge: 0,
                    path: None,
                    target: None,
                    clockwise: false,
                    player: Some(t.who),
                })
            {
                self.strafe_begin(t.position);
            }
        }
        let Some(d) = self.dragon.as_ref() else {
            return;
        };
        let pos = d.position;
        let mut phase = d.phase.clone();
        let collided = false;
        let far = |t: Option<Vec3>| {
            t.map_or(0.0, |t| {
                (t.x - pos.x).powi(2) + (t.y - pos.y).powi(2) + (t.z - pos.z).powi(2)
            })
        };
        let podium = self.podium_top();
        // The egg's place (`getHeightmapPos` at the podium) and its centre.
        let egg = Vec3::new(0.0, podium.y, 0.0);
        let egg_centre = Vec3::new(0.5, podium.y + 0.5, 0.5);
        let mut next: Option<Phase> = None;
        // Where the player a new strafe goes after stands.
        let mut strafe_at: Option<Vec3> = None;
        match &mut phase {
            Phase::Holding {
                path,
                target,
                clockwise,
            } => {
                let dt = far(*target);
                if dt < 100.0 || dt > 22500.0 || collided {
                    let done = path.as_ref().is_some_and(|p| p.0.done());
                    let mut chosen = false;
                    if done {
                        let crystals = self.own_fight_crystals().unwrap_or(0);
                        let r = &mut self.dragon.as_mut().expect("dragon").random;
                        if r.next_int_bound(crystals + 3).unwrap_or(1) == 0 {
                            next = Some(Phase::LandingApproach {
                                path: None,
                                target: None,
                            });
                            chosen = true;
                        } else if let Some(nearest) = nearest_enemy(&players, egg, None, |_| true) {
                            let dist = nearest.position.distance_squared(egg_centre) / 512.0;
                            let r = &mut self.dragon.as_mut().expect("dragon").random;
                            if r.next_int_bound((dist + 2.0) as i32).unwrap_or(1) == 0
                                || r.next_int_bound(crystals + 2).unwrap_or(1) == 0
                            {
                                next = Some(Phase::Strafe {
                                    charge: 0,
                                    path: None,
                                    target: None,
                                    clockwise: false,
                                    player: Some(nearest.who),
                                });
                                strafe_at = Some(nearest.position);
                                chosen = true;
                            }
                        }
                    }
                    if !chosen {
                        if path.as_ref().is_none_or(|p| p.0.done()) {
                            *path = self.ring_path(clockwise, true).map(PathBox);
                        }
                        if let Some(t) = self.next_target(path) {
                            *target = Some(t);
                        }
                    }
                }
            }
            Phase::Strafe {
                charge,
                path,
                target,
                clockwise,
                player,
            } => {
                // Its target as it is now, whatever became of it; gone from
                // the level, or never found: back to the holding pattern.
                let tracked = player.and_then(|who| players.iter().find(|p| p.who == who));
                let Some(pp) = tracked.map(|p| p.position) else {
                    next = Some(Phase::Holding {
                        path: None,
                        target: None,
                        clockwise: false,
                    });
                    self.dragon.as_mut().expect("dragon").phase = phase;
                    if let Some(n) = next {
                        self.change_dragon_phase(n);
                    }
                    return;
                };
                if path.as_ref().is_some_and(|p| p.0.done()) {
                    let dist = pp.subtract(pos).horizontal_distance();
                    let ho = (f64::from(0.4_f32) + dist / 80.0 - 1.0).min(10.0);
                    *target = Some(Vec3::new(pp.x, pp.y + ho, pp.z));
                }
                let dt = far(*target);
                if dt < 100.0 || dt > 22500.0 {
                    if path.as_ref().is_none_or(|p| p.0.done()) {
                        *path = self.ring_path(clockwise, false).map(PathBox);
                    }
                    if let Some(t) = self.next_target(path) {
                        *target = Some(t);
                    }
                }
                let d2 = (pp.x - pos.x).powi(2) + (pp.y - pos.y).powi(2) + (pp.z - pos.z).powi(2);
                // Entity.hasLineOfSight: eye to eye (the dragon's eye is 0.85 of
                // its 8 block height), blocks only.
                let sees = d2 < 4096.0 && {
                    let eye = Vec3::new(pos.x, pos.y + 6.8, pos.z);
                    let target_eye =
                        tracked.map_or(pp.y + 1.62, |p| p.bounds.max_position().y - 0.18);
                    self.mob_world_base(&[])
                        .line_of_sight(eye, Vec3::new(pp.x, target_eye, pp.z))
                };
                if sees {
                    *charge += 1;
                    let d = self.dragon.as_ref().expect("dragon");
                    if *charge >= 5 && within_strafe_angle(d.yaw, pp.x - pos.x, pp.z - pos.z) {
                        // From the head, one block back along the view vector.
                        let head = d.parts[0].0;
                        let view = super::pick_view_vector(d.yaw, 0.0);
                        let start =
                            Vec3::new(head.x - view[0], head.y + 0.5 + 0.5, head.z - view[2]);
                        let to = Vec3::new(pp.x - start.x, pp.y + 0.9 - start.y, pp.z - start.z);
                        self.spawn_dragon_fireball(start, to);
                        *charge = 0;
                        next = Some(Phase::Holding {
                            path: None,
                            target: None,
                            clockwise: false,
                        });
                    }
                } else if *charge > 0 {
                    *charge -= 1;
                }
            }
            Phase::LandingApproach { path, target } => {
                let dt = far(*target);
                if dt < 100.0 || dt > 22500.0 || collided {
                    if path.as_ref().is_none_or(|p| p.0.done()) {
                        let current = self.closest_node(pos.x, pos.y, pos.z);
                        // NEAR_EGG_TARGETING: the enemy nearest the egg.
                        let near_egg = nearest_enemy(&players, egg, None, |_| true);
                        let target_node = match near_egg.map(|p| p.position) {
                            Some(pp) => {
                                let aim = glam::DVec2::new(pp.x, pp.z).normalize_or_zero();
                                self.closest_node(-aim.x * 40.0, 105.0, -aim.y * 40.0)
                            }
                            None => self.closest_node(40.0, podium.y, 0.0),
                        };
                        let last = [
                            podium.x.floor() as i32,
                            podium.y as i32,
                            podium.z.floor() as i32,
                        ];
                        let mut p = self.dragon_path(current, target_node, Some(last));
                        if let Some(p) = p.as_mut() {
                            p.advance();
                        }
                        *path = p.map(PathBox);
                    }
                    if let Some(t) = self.next_target(path) {
                        *target = Some(t);
                    }
                    if path.as_ref().is_some_and(|p| p.0.done()) {
                        next = Some(Phase::Landing { target: None });
                    }
                }
            }
            Phase::Landing { target } => {
                let t = *target.get_or_insert(podium);
                if (t.x - pos.x).powi(2) + (t.y - pos.y).powi(2) + (t.z - pos.z).powi(2) < 1.0 {
                    self.dragon.as_mut().expect("dragon").flame_count = 0;
                    next = Some(Phase::Scanning { time: 0 });
                }
            }
            Phase::Takeoff {
                first,
                path,
                target,
            } => {
                if !*first && path.is_some() {
                    if (podium.x - pos.x).powi(2)
                        + (podium.y - pos.y).powi(2)
                        + (podium.z - pos.z).powi(2)
                        >= 100.0
                    {
                        next = Some(Phase::Holding {
                            path: None,
                            target: None,
                            clockwise: false,
                        });
                    }
                } else {
                    *first = false;
                    let current = self.closest_node(pos.x, pos.y, pos.z);
                    let look = self.dragon_look();
                    let mut t = self.closest_node(-look[0] * 40.0, 105.0, -look[2] * 40.0) as i32;
                    // DragonTakeoffPhase.findNewTarget: `aliveCrystals() > 0`.
                    if self.own_fight_crystals().is_some_and(|c| c > 0) {
                        t = t.rem_euclid(12);
                    } else {
                        t = ((t - 12) & 7) + 12;
                    }
                    let mut p = self.dragon_path(current, t as usize, None).map(PathBox);
                    if let Some(pb) = p.as_mut() {
                        pb.0.advance();
                    }
                    if let Some(t) = self.next_target(&mut p) {
                        *target = Some(t);
                    }
                    *path = p.or(Some(PathBox(Path::default())));
                }
            }
            Phase::Scanning { time } => {
                *time += 1;
                // scanTargeting: within 20 blocks, at most 10 above or below.
                let near = nearest_enemy(&players, pos, Some((pos, 20.0)), |p| {
                    (p.position.y - pos.y).abs() <= 10.0
                })
                .map(|p| p.position);
                if let Some(pp) = near {
                    if *time > 25 {
                        next = Some(Phase::Attacking { ticks: 0 });
                    } else {
                        let d = self.dragon.as_mut().expect("dragon");
                        // It turns only while the player is more than 10 degrees off its
                        // heading (`Math.acos` of the float dot, in degrees, plus 0.5).
                        let aim = vanilla_normalize(glam::DVec3::new(
                            pp.x - d.position.x,
                            0.0,
                            pp.z - d.position.z,
                        ));
                        let r = f64::from(d.yaw * trig::DEG_TO_RAD);
                        let dir = vanilla_normalize(glam::DVec3::new(
                            f64::from(trig::sin(r)),
                            0.0,
                            f64::from(-trig::cos(r)),
                        ));
                        let dot = dir.dot(aim) as f32;
                        let angle =
                            (f64::from(dot).acos() * f64::from(trig::RAD_TO_DEG)) as f32 + 0.5;
                        if angle < 0.0 || angle > 10.0 {
                            let head = d.parts[0].0;
                            let (xd, zd) = (pp.x - head.x, pp.z - head.z);
                            let delta = wrap64(
                                180.0
                                    - trig::atan2(xd, zd) * f64::from(trig::RAD_TO_DEG)
                                    - f64::from(d.yaw),
                            )
                            .clamp(-100.0, 100.0);
                            d.yaw_accel *= 0.8;
                            let dist = ((xd * xd + zd * zd).sqrt() as f32 + 1.0).min(40.0);
                            d.yaw_accel += delta as f32 * (0.7 / dist / dist);
                            d.yaw += d.yaw_accel;
                        }
                    }
                } else if *time >= 100 {
                    // CHARGE_TARGETING: within 150 blocks.
                    let charge = nearest_enemy(&players, pos, Some((pos, 150.0)), |_| true);
                    next = Some(match charge {
                        Some(p) => Phase::Charging {
                            target: Some(p.position),
                            since: 0,
                        },
                        None => Phase::Takeoff {
                            first: true,
                            path: None,
                            target: None,
                        },
                    });
                }
            }
            Phase::Attacking { ticks } => {
                // The growl is `doClientTick`'s (`remote_dragon_phase_tick`).
                *ticks += 1;
                if *ticks > 40 {
                    next = Some(Phase::Flaming { ticks: 0 });
                }
            }
            Phase::Flaming { ticks } => {
                *ticks += 1;
                if *ticks >= 200 {
                    let count = self.dragon.as_ref().map_or(0, |d| d.flame_count);
                    next = Some(if count >= 4 {
                        Phase::Takeoff {
                            first: true,
                            path: None,
                            target: None,
                        }
                    } else {
                        Phase::Scanning { time: 0 }
                    });
                } else if *ticks == 10 {
                    let d = self.dragon.as_ref().expect("dragon");
                    let head = d.parts[0].0;
                    let look = glam::DVec2::new(head.x - pos.x, head.z - pos.z).normalize_or_zero();
                    let (x, z) = (head.x + look.x * 2.5, head.z + look.y * 2.5);
                    let mut y = head.y + 0.5;
                    let (xi, zi) = (x.floor() as i32, z.floor() as i32);
                    while y > 0.0
                        && self
                            .res
                            .facts()
                            .is_air(self.world.block(xi, y.floor() as i32, zi))
                    {
                        y -= 1.0;
                    }
                    let id = self.take_entity_id();
                    self.breath_clouds.push(Breath {
                        attachment_lifetime: Default::default(),
                        join: Default::default(),
                        id,
                        at: [x, y.floor() + 1.0, z],
                        motion: [0.0; 3],
                        radius: 5.0,
                        age: 0,
                        duration: 200,
                        from_dragon: true,
                        victims: Vec::new(),
                        potion: None,
                    });
                    if let Some(d) = self.dragon.as_mut() {
                        d.flame = Some(id);
                    }
                }
            }
            Phase::Charging { target, since } => {
                if target.is_none() || charge_tick(since, far(*target), collided) {
                    next = Some(Phase::Holding {
                        path: None,
                        target: None,
                        clockwise: false,
                    });
                }
            }
            Phase::Dying { target, time } => {
                // `DragonDeathPhase.doClientTick` on the integrated dragon's
                // client copy: `time++ % 10` (the `dup_x1` bytecode leaves
                // the old time for the test), so an explosion puff on the
                // first dying tick and every ten after, through the whole
                // dying flight. The remote copy draws the same puff in
                // `remote_dragon_phase_tick`.
                if *time % 10 == 0 {
                    let o = {
                        let d = self.dragon.as_mut().expect("dragon");
                        dying_puff_offset(&mut d.client_random)
                    };
                    self.particles.add(
                        &ParticleOptions::simple(ParticleType::ExplosionEmitter),
                        [pos.x + o[0], pos.y + 2.0 + o[1], pos.z + o[2]],
                        [0.0; 3],
                    );
                }
                *time += 1;
                let t = *target.get_or_insert(Vec3::new(
                    0.5,
                    f64::from(self.motion_blocking_no_leaves(0, 0)),
                    0.5,
                ));
                let dt = (t.x - pos.x).powi(2) + (t.y - pos.y).powi(2) + (t.z - pos.z).powi(2);
                let d = self.dragon.as_mut().expect("dragon");
                d.health = if !(100.0..=22500.0).contains(&dt) {
                    0.0
                } else {
                    1.0
                };
            }
            Phase::Hover { target } => {
                target.get_or_insert(pos);
            }
        }
        let d = self.dragon.as_mut().expect("dragon");
        d.phase = phase;
        if let Some(n) = next
            && self.change_dragon_phase(n)
            && let Some(at) = strafe_at
        {
            self.strafe_begin(at);
        }
    }
    /// `EnderDragon.getHeadLookVector`.
    fn dragon_look(&self) -> [f64; 3] {
        let Some(d) = self.dragon.as_ref() else {
            return [0.0; 3];
        };
        let pitch = match d.phase {
            Phase::Landing { .. } | Phase::Takeoff { .. } => {
                let p = self.podium_top();
                let dist = ((p.x - d.position.x).powi(2)
                    + (p.y - d.position.y).powi(2)
                    + (p.z - d.position.z).powi(2))
                .sqrt() as f32
                    / 4.0;
                -6.0 / dist.max(1.0) * 1.5 * 5.0
            }
            _ if d.phase.sitting() => -45.0,
            _ => 0.0,
        };
        super::pick_view_vector(d.yaw, pitch)
    }
    /// `getHeadLookVector(1).normalize()`, which the phases' `doClientTick`s
    /// take (a look the dragon has never turned from stays the zero vector).
    fn dragon_look_normalised(&self) -> [f64; 3] {
        let look = self.dragon_look();
        let norm = (look[0] * look[0] + look[1] * look[1] + look[2] * look[2]).sqrt();
        if norm < 1.0e-5 {
            [0.0; 3]
        } else {
            [look[0] / norm, look[1] / norm, look[2] / norm]
        }
    }
    /// `EnderDragon.aiStep` (and `tickDeath`) for the dragon.
    fn tick_dragon(&mut self) {
        // Entity.baseTick: the saved invulnerability window counts down
        // (arismoko/horizon#916), before the dragon's own borrow of the game.
        if let Some(id) = self.dragon.as_ref().map(|d| d.id) {
            self.tick_saved_invulnerable_time(id);
        }
        let Some(d) = self.dragon.as_mut() else {
            return;
        };
        // Entity.processFlappingMovement, first in aiStep (a dying dragon's
        // too): last tick's wing beat posts FLAP from where the dragon is now,
        // before this tick's flap step. The dragon's movement emission is ALL.
        if d.flapping() {
            let (id, p) = (d.id, d.position);
            self.post_dragon_event("minecraft:flap", id, [p.x, p.y, p.z]);
        }
        // A mod's game-event hook may have removed it.
        let Some(d) = self.dragon.as_mut() else {
            return;
        };
        d.previous = d.position;
        d.previous_yaw = d.yaw;
        d.previous_body_yaw = d.body_yaw;
        d.previous_head_yaw = d.head_yaw;
        d.old_flap = d.flap;
        d.ticks += 1;
        d.hurt_time = (d.hurt_time - 1).max(0);
        d.invulnerable = (d.invulnerable - 1).max(0);
        for part in &mut d.parts {
            part.1 = part.0;
        }
        if !d.alive() {
            self.tick_dragon_death();
            return;
        }
        let silent = self.dragon_silent();
        let d = self.dragon.as_mut().expect("dragon");
        // Mob.baseTick: the ambient sound, rarer right after one.
        let roll = d.random.next_int_bound(1000).unwrap_or(999);
        let waited = d.ambient_time;
        d.ambient_time += 1;
        if roll < waited {
            d.ambient_time = -AMBIENT_INTERVAL;
            let at = [d.position.x, d.position.y, d.position.z];
            // LivingEntity.makeSound draws getVoicePitch from the dragon's own
            // random, then Entity.playSound plays nothing for a silent dragon.
            let r = &mut d.random;
            let pitch = (r.next_float() - r.next_float()) * 0.2 + 1.0;
            if !silent {
                self.audio.play(
                    "minecraft:entity.ender_dragon.ambient",
                    Some(at),
                    5.0,
                    pitch,
                );
            }
        }
        let d = self.dragon.as_mut().expect("dragon");
        // processFlappingMovement: the wing beats. Their sound (`onFlap`,
        // `SoundEvents.ENDER_DRAGON_FLAP`) and the growl (`ENDER_DRAGON_GROWL`)
        // are the client's (`level().isClientSide()`): each player's copy
        // plays them (`tick_remote_dragon`), so the server sends neither.
        // flapSpeed's `(float) Math.pow(2.0, movement.y)`.
        let v = d.velocity;
        let mut flap_speed = 0.2 / (((v.x * v.x + v.z * v.z).sqrt() as f32) * 10.0 + 1.0);
        flap_speed *= 2f64.powf(v.y) as f32;
        d.flap += if d.phase.sitting() {
            0.1
        } else if d.in_wall {
            flap_speed * 0.5
        } else {
            flap_speed
        };
        // checkCrystals: heal 1 every 10 ticks from the nearest crystal, found
        // among those touching the dragon's box grown by 32.
        let crystals = &self.crystals;
        let d = self.dragon.as_mut().expect("dragon");
        // `EndCrystal.isRemoved`.
        d.nearest_crystal = d.nearest_crystal.filter(|&c| crystals.locate(c).is_some());
        if d.nearest_crystal.is_some() && d.ticks % 10 == 0 && d.health < MAX_HEALTH {
            // LivingEntity.setHealth clamps to the maximum.
            d.health = (d.health + 1.0).min(MAX_HEALTH);
        }
        if d.random.next_int_bound(10).unwrap_or(1) == 0 {
            let p = d.position;
            let nearest = self.nearest_crystal_to(p);
            self.dragon.as_mut().expect("dragon").nearest_crystal = nearest;
        }
        let d = self.dragon.as_mut().expect("dragon");
        d.yaw = wrap(d.yaw);
        // EnderDragon.aiStep with isNoAi: the flap stops half way, and nothing
        // else moves it (no flight history, phase, steering or parts), but
        // LivingEntity.tick still runs the inherited Mob.tickHeadTurn after aiStep.
        if d.no_ai {
            d.flap = 0.5;
            d.tick_body_rotation();
            return;
        }
        d.record();
        self.tick_phase();
        // Steering towards the phase's fly target.
        let Some(d) = self.dragon.as_mut() else {
            return;
        };
        if let Some(t) = d.phase.target() {
            let (xd, mut yd, zd) = (t.x - d.position.x, t.y - d.position.y, t.z - d.position.z);
            let dist2 = xd * xd + yd * yd + zd * zd;
            let max = f64::from(d.phase.fly_speed());
            let horizontal = (xd * xd + zd * zd).sqrt();
            if horizontal > 0.0 {
                yd = (yd / horizontal).clamp(-max, max);
            }
            d.velocity.y += yd * 0.1;
            d.yaw = wrap(d.yaw);
            // Mth.sin / Mth.cos (the table) and Mth.atan2, as vanilla computes them: a hovering
            // dragon's target is a hair away, where the exact functions turn it another way.
            let aim = vanilla_normalize(glam::DVec3::new(xd, t.y - d.position.y, zd));
            let r = f64::from(d.yaw * trig::DEG_TO_RAD);
            let dir = vanilla_normalize(glam::DVec3::new(
                f64::from(trig::sin(r)),
                d.velocity.y,
                f64::from(-trig::cos(r)),
            ));
            let dot = ((dir.dot(aim) as f32 + 0.5) / 1.5).max(0.0);
            if xd.abs() > f64::from(1.0e-5_f32) || zd.abs() > f64::from(1.0e-5_f32) {
                let rot =
                    (d.velocity.x * d.velocity.x + d.velocity.z * d.velocity.z).sqrt() as f32 + 1.0;
                let turn = match d.phase {
                    Phase::Landing { .. } => rot.min(40.0) / rot,
                    _ => 0.7 / rot.min(40.0) / rot,
                };
                let delta = wrap(180.0 - trig::atan2(xd, zd) as f32 * trig::RAD_TO_DEG - d.yaw)
                    .clamp(-50.0, 50.0);
                d.yaw_accel *= 0.8;
                d.yaw_accel += delta * turn;
                d.yaw += d.yaw_accel * 0.1;
            }
            let span = (2.0 / (dist2 + 1.0)) as f32;
            let speed = 0.06 * (dot * span + (1.0 - span));
            // moveRelative(speed, (0, 0, -1)): getInputVector in doubles, Mth's sine.
            let r = f64::from(d.yaw * trig::DEG_TO_RAD);
            d.velocity.x += f64::from(speed) * f64::from(trig::sin(r));
            d.velocity.z += -f64::from(speed) * f64::from(trig::cos(r));
            let step = if d.in_wall { 0.800000011920929 } else { 1.0 };
            // The dragon's Entity.move is this physics-less step (arismoko/horizon#2414): it
            // goes through the move gate like every other move, self cause,
            // before the position is written.
            let gate = horizon_client::move_gate::armed(
                &self.loop_context,
                d.id,
                "minecraft:ender_dragon",
                horizon_world::entity_move::MoverType::SelfMovement,
                Vec3::new(
                    d.velocity.x * step,
                    d.velocity.y * step,
                    d.velocity.z * step,
                ),
            );
            if !gate.skipped() {
                let moved = gate.delta();
                d.position = Vec3::new(
                    d.position.x + moved.x,
                    d.position.y + moved.y,
                    d.position.z + moved.z,
                );
            }
            let actual =
                vanilla_normalize(glam::DVec3::new(d.velocity.x, d.velocity.y, d.velocity.z));
            let slide = 0.8 + 0.15 * (actual.dot(dir) + 1.0) / 2.0;
            d.velocity = Vec3::new(
                d.velocity.x * slide,
                d.velocity.y * 0.9100000262260437,
                d.velocity.z * slide,
            );
        }
        self.place_dragon_parts();
        self.dragon_contacts();
        // The chunks the dragon passes through re-save their entity lists.
        if let Some(d) = self.dragon.as_ref() {
            for p in [d.previous, d.position] {
                self.world
                    .modified
                    .insert((p.x.floor() as i32 >> 4, p.z.floor() as i32 >> 4));
            }
        }
    }
    /// The part positions from the yaw and the flight history.
    fn place_dragon_parts(&mut self) {
        let Some(d) = self.dragon.as_mut() else {
            return;
        };
        // Mth.sin / Mth.cos on floats, as EnderDragon.aiStep places them.
        let msin = |a: f32| trig::sin(f64::from(a));
        let mcos = |a: f32| trig::cos(f64::from(a));
        let tilt = (d.sample(5).0 - d.sample(10).0) as f32 * 10.0 * trig::DEG_TO_RAD;
        let (ct, st) = (mcos(tilt), msin(tilt));
        let r1 = d.yaw * trig::DEG_TO_RAD;
        let (s1, c1) = (msin(r1), mcos(r1));
        let p = d.position;
        let set = |d: &mut Dragon, i: usize, x: f32, y: f64, z: f32| {
            d.parts[i].0 = Vec3::new(p.x + f64::from(x), p.y + y, p.z + f64::from(z));
        };
        set(d, 2, s1 * 0.5, 0.0, -c1 * 0.5);
        set(d, 6, c1 * 4.5, 2.0, s1 * 4.5);
        set(d, 7, c1 * -4.5, 2.0, s1 * -4.5);
        let r2 = d.yaw * trig::DEG_TO_RAD - d.yaw_accel * 0.01;
        let (s2, c2) = (msin(r2), mcos(r2));
        let y_off = if d.phase.sitting() {
            -1.0
        } else {
            d.sample(5).0 - d.sample(0).0
        } as f32;
        set(
            d,
            0,
            s2 * 6.5 * ct,
            f64::from(y_off + st * 6.5),
            -c2 * 6.5 * ct,
        );
        set(
            d,
            1,
            s2 * 5.5 * ct,
            f64::from(y_off + st * 5.5),
            -c2 * 5.5 * ct,
        );
        let p1 = d.sample(5);
        for i in 0..3 {
            let p0 = d.sample(12 + i * 2);
            let rot = d.yaw * trig::DEG_TO_RAD + wrap(p0.1 - p1.1) * trig::DEG_TO_RAD;
            let (ss, cc) = (msin(rot), mcos(rot));
            let dd = (i as f32 + 1.0) * 2.0;
            let x = -(s1 * 1.5 + ss * dd) * ct;
            let y = p0.0 - p1.0 - f64::from((dd + 1.5) * st) + 1.5;
            let z = (c1 * 1.5 + cc * dd) * ct;
            set(d, 3 + i, x, y, z);
        }
        d.tick_body_rotation();
    }
    /// `Level.getEntity`: revenge goals must resolve a dragon too.
    pub(super) fn dragon_targets(&self) -> Vec<(u32, horizon_client::mobs::TargetInfo)> {
        let target = |d: &Dragon| {
            let p = d.position;
            let bounds = Aabb::new(
                Vec3::new(p.x - 8.0, p.y, p.z - 8.0),
                Vec3::new(p.x + 8.0, p.y + 8.0, p.z + 8.0),
            );
            (
                d.id,
                horizon_client::mobs::TargetInfo {
                    position: p,
                    eye_y: p.y + 6.8,
                    bounds,
                    hitbox: bounds,
                    alive: true,
                    can_be_seen_as_enemy: true,
                    is_player: false,
                    creative: false,
                    passenger: false,
                },
            )
        };
        self.dragon
            .iter()
            .filter(|d| d.alive())
            .map(target)
            .collect()
    }
    /// Wing knockback, head and neck damage, and breaking blocks in the way.
    fn dragon_contacts(&mut self) {
        let Some(d) = self.dragon.as_ref() else {
            return;
        };
        let sitting = d.phase.sitting();
        let recently_hurt = d.hurt_time > 0;
        let body = d.part_box(2);
        let (bc, bz) = (
            (body.min_position().x + body.max_position().x) / 2.0,
            (body.min_position().z + body.max_position().z) / 2.0,
        );
        let wings = [d.part_box(6), d.part_box(7)];
        let heads = [d.part_box(0), d.part_box(1)];
        if !recently_hurt {
            // EntitySelector.NO_CREATIVE_OR_SPECTATOR, every player alike.
            let players: Vec<FightPlayer> = self
                .fight_players()
                .into_iter()
                .filter(|p| p.alive && !p.creative && !p.spectator)
                .collect();
            // `Entity.doTeamsAllowDamage` of the dragon against each player,
            // as the mob loop below asks it: wings still push a protected
            // teammate, but neither wing nor head damage lands.
            let dragon_team = self.mob_team(d.id);
            let allowed: Vec<bool> = players
                .iter()
                .map(|p| {
                    let theirs = match p.who {
                        FightWho::Host => self.player_team(),
                        FightWho::Guest(conn) => self
                            .lan
                            .as_ref()
                            .and_then(|h| h.hub.guest(conn))
                            .and_then(|g| self.score.board.players_team(&g.name)),
                    };
                    horizon_client::scoreboard::teams_allow_damage(dragon_team, theirs)
                })
                .collect();
            for (p, &allowed) in players.iter().zip(&allowed) {
                // knockBack, once for each wing whose zone holds them.
                for w in wings {
                    let zone = w
                        .inflate(Vec3::new(4.0, 2.0, 4.0))
                        .move_by(Vec3::new(0.0, -2.0, 0.0));
                    if zone.intersects(p.bounds) {
                        let (xd, zd) = (p.position.x - bc, p.position.z - bz);
                        let dd = (xd * xd + zd * zd).max(0.1);
                        let push = Vec3::new(xd / dd * 4.0, f64::from(0.2_f32), zd / dd * 4.0);
                        self.as_fight_player(p.who, |g| {
                            g.dragon_wing_knock_back(push, sitting, allowed)
                        });
                    }
                }
                // hurt: the head and the neck.
                if allowed {
                    for h in heads {
                        if h.inflate(Vec3::new(1.0, 1.0, 1.0)).intersects(p.bounds) {
                            self.as_fight_player(p.who, |g| {
                                g.dragon_hurts_player("minecraft:mob_attack", 10.0);
                            });
                        }
                    }
                }
            }
        }
        // EnderDragon.aiStep queries living entities, not only players.
        if let Some(d) = self.dragon.as_ref() {
            let frame = horizon_client::mobs::dragon_contacts::Frame {
                dragon_id: d.id,
                origin: d.position,
                center: (bc, bz),
                wings: wings.map(|w| {
                    w.inflate(Vec3::new(4.0, 2.0, 4.0))
                        .move_by(Vec3::new(0.0, -2.0, 0.0))
                }),
                heads: heads.map(|h| h.inflate(Vec3::new(1.0, 1.0, 1.0))),
                sitting,
                recently_hurt,
            };
            // Keep team lookup in Game (including tamed pets' owner teams).
            let allowed: Vec<bool> = self
                .mobs
                .iter()
                .map(|m| {
                    horizon_client::scoreboard::teams_allow_damage(
                        self.mob_team(d.id),
                        self.mob_team_of(m),
                    )
                })
                .collect();
            // knockBack(wing1), knockBack(wing2), hurt(head), hurt(neck): each
            // part's list in turn, so Thorns' level and dragon draws follow it.
            for part in 0..4 {
                for (index, &allowed) in allowed.iter().enumerate() {
                    if horizon_client::mobs::dragon_contacts::contact_part(
                        crate::game::entity::damage_level_of!(self),
                        &mut self.mobs[index],
                        &frame,
                        allowed,
                        part,
                    ) {
                        let id = self.mobs[index].id;
                        self.mob_post_attack(
                            id,
                            Some(horizon_client::mobs::Who::Mob(frame.dragon_id)),
                            Some("minecraft:ender_dragon"),
                            Some("minecraft:mob_attack"),
                        );
                    }
                }
            }
        }
        self.dragon_check_walls();
    }
    /// `Entity.isSilent` of the dragon: its `Silent`, kept with the fields
    /// Horizon models nowhere (`remember_tags`: `/summon`, a load).
    fn dragon_silent(&self) -> bool {
        let raw = self
            .dragon
            .as_ref()
            .filter(|d| d.id != 0)
            .and_then(|d| self.persist.raw.get(&d.id));
        saved_silent(raw)
    }

    /// The dragon's breath clouds (`AreaEffectCloud` with instant damage at
    /// a quarter duration scale): shrinking, puffing particles, harming players and mobs.
    /// `DragonSittingFlamingPhase.end`: the flame cloud goes once the
    /// phase is left.
    /// `EnderDragonPhaseManager.setPhase`, with mods asked first (`dragon_change_phase`):
    /// they may cancel the change or begin another phase instead. A phase the dragon
    /// already holds is no change and is not asked about (`set_phase` keeps its rule for
    /// it). The dying flight is never offered: it always happens, and a listener's
    /// replacement with `Dying` is refused (the asked phase stays). A change asked while the
    /// hook runs for this dragon (a listener hurting it, say) is applied at once without
    /// asking again, so a listener cannot recurse; the guard holds until the outer change
    /// commits. A mod's own `set_phase` never comes here. True when the dragon now begins a
    /// phase.
    fn change_dragon_phase(&mut self, wanted: Phase) -> bool {
        let Some(d) = self.dragon.as_mut() else {
            return false;
        };
        if d.phase.id() == wanted.id() || d.changing_phase || matches!(wanted, Phase::Dying { .. })
        {
            d.set_phase(wanted);
            return true;
        }
        let (id, current) = (d.id, d.native_phase());
        let asked = DragonPhase::from_id(wanted.id()).expect("the phases are the vanilla ones");
        let (mut new_phase, mut cancel) = (asked, false);
        if self.native_authoritative()
            && mod_api::__private::listened(mod_api::HookId::DragonChangePhase)
            && let Some(epoch) = self.native_lifecycle.epoch()
        {
            let dragon = DragonRef::new(mod_api::EntityRef::new(epoch, id));
            if let Some(d) = self.dragon.as_mut() {
                d.changing_phase = true;
            }
            self.native_dragon_change_phase(dragon, current, &mut new_phase, &mut cancel);
            if let Some(d) = self.dragon.as_mut() {
                d.changing_phase = false;
            }
        }
        if new_phase == DragonPhase::Dying {
            new_phase = asked;
        }
        // A listener cannot remove the dragon, but it may have hurt it dead meanwhile.
        let Some(d) = self.dragon.as_mut() else {
            return false;
        };
        // Nor may the outer change overwrite the dying flight a nested hit began.
        if cancel || matches!(d.phase, Phase::Dying { .. }) || new_phase == d.native_phase() {
            return false;
        }
        d.set_phase(if new_phase == asked {
            wanted
        } else {
            Phase::from_id(new_phase.id())
        });
        true
    }
    /// Asks mods about, then applies, the phases a hit requested (`Dragon::request_phase`).
    fn settle_dragon_phases(&mut self) {
        let requests = self
            .dragon
            .as_mut()
            .map(|d| std::mem::take(&mut d.phase_requests))
            .unwrap_or_default();
        for phase in requests {
            self.change_dragon_phase(phase);
        }
    }
    /// `EnderDragon.knockBack` on the player in a wing's zone: pushed away
    /// from the body, and hurt for 5 unless the dragon is perched
    /// (`isSitting`), their teams forbid the damage
    /// (`Entity.doTeamsAllowDamage`), or a mob hurt the player within the
    /// last 2 ticks (`getLastHurtByMobTimestamp() < tickCount - 2`). The
    /// post-attack effects (Thorns) follow the same gate as the damage.
    fn dragon_wing_knock_back(&mut self, push: Vec3, sitting: bool, teams_allow: bool) {
        let now = self.world.game_time;
        let hurt_lately = self.player_hurt_by().is_some_and(|(_, at)| at >= now - 2);
        let hurts = teams_allow && !sitting && !hurt_lately && !self.creative;
        if hurts {
            self.note_dragon_attacker("minecraft:mob_attack");
        }
        let before = self.player.as_mut().map(|p| {
            let before = (p.velocity, std::mem::take(&mut p.health.sync_velocity));
            p.velocity = p.velocity.add_vector(push);
            before
        });
        if hurts {
            let origin = self
                .dragon
                .as_ref()
                .map(|d| [d.position.x, d.position.y, d.position.z]);
            let blocking = self.player_blocking(origin, "minecraft:mob_attack", false);
            let attack = self.current_attack();
            let causing = self.dragon.as_ref().map_or(0, |d| d.id as i32);
            let living_cause = self.dragon.is_some();
            let events_before = self.player.as_ref().map_or(0, |p| p.events.len());
            if let Some(id) = self.health_resources.damage.id("minecraft:mob_attack")
                && let Ok(outcome) = self.hurt_player_equipment(
                    id,
                    5.0,
                    blocking,
                    living_cause,
                    causing,
                    false,
                    &attack,
                    None,
                )
            {
                let recorded = self.player.as_ref().is_some_and(|p| {
                    super::combat::hit_recorded(p.events.get(events_before..), Some(id))
                });
                self.combat.finish_hit("minecraft:mob_attack", recorded);
                self.after_block(
                    outcome,
                    (self.dragon.as_ref().map(|d| d.id), false),
                    HurtSource {
                        damage_type: "minecraft:mob_attack",
                        causing,
                        direct: causing,
                        position: origin,
                    },
                    &attack,
                );
            }
        }
        if let Some((velocity, marked)) = before
            && let Some(p) = self.player.as_mut()
        {
            // The push is tentative only for a damage refusal the teams
            // gate did not cause: vanilla pushes before that gate, so a
            // team-protected player keeps it (a guest's goes out at once).
            if !p.health.sync_velocity && teams_allow {
                p.velocity = velocity;
            }
            p.health.sync_velocity |= marked;
        }
        if teams_allow
            && !sitting
            && !hurt_lately
            && let Some(id) = self.dragon.as_ref().map(|d| d.id)
        {
            self.thorns(id);
        }
    }
}

/// `DragonChargePlayerPhase.doServerTick` once a target is set: true when the
/// charge ends (back to `HOLDING_PATTERN`). Once counting, the post-increment
/// tests the old value against 10; when that fails the distance test still
/// runs and steps the counter again, so near the point it climbs by 2 a tick:
/// the charge ends 6 ticks after reaching the point if the dragon stays within
/// 10 blocks, 10 if it leaves at once.
fn charge_tick(since: &mut i32, dist_sq: f64, collided: bool) -> bool {
    if *since > 0 {
        let old = *since;
        *since += 1;
        if old >= 10 {
            return true;
        }
    }
    if dist_sq < 100.0 || dist_sq > 22500.0 || collided {
        *since += 1;
    }
    false
}

//! Passive, social, and animal goals (`AvoidEntity`, `Tempt`, `Breed`, `FollowParent`, `FollowMob`).
use super::*;

/// What an AvoidEntityGoal flees from.
#[derive(Clone, Debug)]
pub enum Avoid {
    Player,
    Species(Vec<Species>),
}
/// AvoidEntityGoal.
#[derive(Clone, Debug)]
pub struct AvoidEntity {
    pub what: Avoid,
    pub max_dist: f32,
    pub walk: f64,
    pub sprint: f64,
    /// Extra condition on the avoider (e.g. untamed cats only).
    pub when: Option<fn(&Mob) -> bool>,
    /// Extra condition on the player or mob avoided (`AvoidEntityGoal`'s
    /// predicate: a sneaking player, a tame wolf).
    pub player_when: Option<fn(&Mob, &super::super::PlayerView) -> bool>,
    pub seen_when: Option<fn(&Seen) -> bool>,
    from: Vec3,
    /// The mob being avoided (`toAvoid`), when it is one.
    pub found: Option<u32>,
    /// `toAvoid` when it is a player: the player fled from, among every player of the level.
    player: Option<super::super::PlayerKey>,
}
impl AvoidEntity {
    pub fn new(what: Avoid, max_dist: f32, walk: f64, sprint: f64) -> Self {
        Self {
            what,
            max_dist,
            walk,
            sprint,
            when: None,
            player_when: None,
            seen_when: None,
            from: Vec3::ZERO,
            found: None,
            player: None,
        }
    }
    pub fn when(mut self, f: fn(&Mob) -> bool) -> Self {
        self.when = Some(f);
        self
    }
    pub fn player_when(mut self, f: fn(&Mob, &super::super::PlayerView) -> bool) -> Self {
        self.player_when = Some(f);
        self
    }
    pub fn seen_when(mut self, f: fn(&Seen) -> bool) -> Self {
        self.seen_when = Some(f);
        self
    }
    /// `AvoidEntityGoal.canUse`: the target the goal flees from, before the
    /// random retreat position and the path. The candidates are the entities
    /// whose box meets the mob's box inflated by `(maxDist, 3.0, maxDist)`, and
    /// the nearest of them that passes `TargetingConditions.forCombat()` is
    /// taken: for the player that is `canAttack` (`LivingEntity.canAttack`
    /// refuses a player in Peaceful), the range scaled by `getVisibilityPercent`
    /// with a floor of 2 and line of sight required; the species arm needs the
    /// line of sight too, because `checkLineOfSight` defaults to true. Without
    /// them an animal fled a player behind a wall, a sneaking or invisible one
    /// from the full range, and in Peaceful where vanilla animals ignore the
    /// player.
    pub(super) fn avoid_target(&mut self, m: &mut Mob, cx: &mut Cx) -> Option<Vec3> {
        let max = f64::from(self.max_dist);
        // `getEntitiesOfClass(avoidClass, getBoundingBox().inflate(maxDist, 3.0, maxDist))`: a
        // player or mob whose box is more than three blocks above or below the mob's box is no
        // candidate, however large `maxDist` is.
        let reach = m.bounds().inflate(Vec3::new(max, 3.0, max));
        if matches!(self.what, Avoid::Player) {
            // `getNearestEntity` over the players in the box: the nearest to the mob that passes
            // `TargetingConditions.forCombat()`, which may be a farther player than the tick's.
            // `can_target_player` refuses a player in Peaceful (`spares_players`).
            let at = m.position;
            self.player = cx.w.nearest_player(m, at, |m, w| {
                w.selected_player().is_some_and(|p| {
                    self.player_when.is_none_or(|f| f(m, p)) && reach.intersects(p.bounds)
                }) && m.can_target_player(w, max, true)
            });
            return self
                .player
                .and_then(|key| cx.w.player_view(key))
                .map(|p| p.position);
        }
        let Avoid::Species(list) = &self.what else {
            return None;
        };
        let id = m.id;
        let seen_when = self.seen_when;
        let hit = cx.w.nearest_species(m.position, max, list, move |s| {
            s.id != id
                && !s.invulnerable
                && list.contains(&s.species)
                && seen_when.is_none_or(|f| f(s))
                && reach.intersects(s.bounds)
                && m.distance_sqr(s.position) <= max * max
                && m.sees(cx.w, Who::Mob(s.id))
        });
        self.found = hit.map(|s| s.id);
        hit.map(|s| s.position)
    }
}
impl Goal for AvoidEntity {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if let Some(f) = self.when
            && !f(m)
        {
            return false;
        }
        let max = f64::from(self.max_dist);
        let Some(from) = self.avoid_target(m, cx) else {
            return false;
        };
        // The player arm already applied the visibility-scaled range (floor 2);
        // the species arm only got a box test from `nearby`.
        if !matches!(self.what, Avoid::Player) && m.distance_sqr(from) > max * max {
            return false;
        }
        let Some(pos) = m.default_random_pos_away(cx.w, 16, 7, [from.x, from.y, from.z]) else {
            return false;
        };
        let to_pos =
            (from.x - pos[0]).powi(2) + (from.y - pos[1]).powi(2) + (from.z - pos[2]).powi(2);
        if to_pos < m.distance_sqr(from) {
            return false;
        }
        self.from = from;
        let path = m.create_path_to(cx.w, pos.map(jmath::floor_i32), 0);
        m.ai.pending_path = path;
        m.ai.pending_path.is_some()
    }
    fn can_continue(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        !m.ai.nav.is_done()
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        let path = m.ai.pending_path.take();
        m.nav_move_to_path(cx.w, path, self.walk);
    }
    /// `AvoidEntityGoal.tick`: the sprint speed within seven blocks of the player or
    /// mob fled from, the walking speed beyond.
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let from = match &self.what {
            // `distanceToSqr(toAvoid)`: the player fled from, not whichever the tick sees.
            Avoid::Player => self
                .player
                .and_then(|key| cx.w.player_view(key))
                .map(|p| p.position)
                .unwrap_or(self.from),
            Avoid::Species(_) => self.from,
        };
        m.ai.nav.speed_modifier = if m.distance_sqr(from) < 49.0 {
            self.sprint
        } else {
            self.walk
        };
    }
}
/// TemptGoal: follow a player holding one of the items.
#[derive(Clone, Debug)]
pub struct Tempt {
    pub speed: f64,
    pub items: Arc<[String]>,
    pub can_scare: bool,
    pub stop_distance: f64,
    /// `TemptGoal.player`: the player it follows.
    player: Option<super::super::PlayerKey>,
    p: [f64; 3],
    rot: [f64; 2],
    calm_down: i32,
}
impl Tempt {
    pub fn new(speed: f64, items: Arc<[String]>, can_scare: bool) -> Self {
        Self {
            speed,
            items,
            can_scare,
            stop_distance: 2.5,
            player: None,
            p: [0.0; 3],
            rot: [0.0; 2],
            calm_down: 0,
        }
    }
    /// `TemptGoal.player`: the player it follows, for a wrapper goal that
    /// tracks them by identity (`CatTemptGoal.selectedPlayer`).
    pub fn tempting_player(&self) -> Option<super::super::PlayerKey> {
        self.player
    }
    fn wants(&self, item: &Option<Arc<str>>) -> bool {
        item.as_ref()
            .is_some_and(|i| self.items.iter().any(|t| t.as_str() == &**i))
    }
    /// `TEMPT_TARGETING.range(TEMPT_RANGE).selector(shouldFollow)` for the
    /// tick's player: in play, holding the item, within the range scaled by
    /// their visibility.
    fn tempted_by(&self, m: &Mob, w: &MobWorld) -> bool {
        let Some(p) = w.selected_player() else {
            return false;
        };
        let wants =
            p.alive && !p.spectator && (self.wants(&p.main_hand) || self.wants(&p.off_hand));
        // With no visibility hook to answer, a player who is not tempting or
        // past the widest possible range (visibility clamps to 10, so the
        // reach is at most 100 blocks) cannot start the goal whatever the
        // visibility would be: skip computing it. A hook is still asked every
        // call, exactly as before.
        if w.mob_hooks.is_none() && !wants {
            return false;
        }
        let dist = m.distance_sqr(p.position);
        if w.mob_hooks.is_none() && dist > 10_000.0 {
            return false;
        }
        let range = w.player_visibility(p, m.id, p.visibility_percent(&m.kind.id));
        wants && dist <= (10.0 * range).max(2.0).powi(2)
    }
}
impl Goal for Tempt {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | LOOK
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if self.calm_down > 0 {
            self.calm_down -= 1;
            return false;
        }
        // `getNearestPlayer(targetingConditions, mob)`: of every player of the
        // level, the nearest one holding the item.
        let at = m.position;
        self.player = cx.w.nearest_player(m, at, |m, w| self.tempted_by(m, w));
        self.player.is_some()
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if self.can_scare
            && let Some(p) = self.player.and_then(|key| cx.w.player_view(key))
        {
            if m.distance_sqr(p.position) < 36.0 {
                let moved = (p.position.x - self.p[0]).powi(2)
                    + (p.position.y - self.p[1]).powi(2)
                    + (p.position.z - self.p[2]).powi(2);
                if moved > 0.010_000_000_000_000_002 {
                    return false;
                }
                let (yaw, pitch) = look_angles(p.look);
                if (pitch - self.rot[0]).abs() > 5.0 || (yaw - self.rot[1]).abs() > 5.0 {
                    return false;
                }
            } else {
                self.p = [p.position.x, p.position.y, p.position.z];
            }
            let (yaw, pitch) = look_angles(p.look);
            self.rot = [pitch, yaw];
        }
        self.can_use(m, cx)
    }
    fn start(&mut self, _: &mut Mob, cx: &mut Cx) {
        if let Some(p) = self.player.and_then(|key| cx.w.player_view(key)) {
            self.p = [p.position.x, p.position.y, p.position.z];
        }
    }
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        self.player = None;
        m.nav_stop();
        self.calm_down = reduced(100);
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let Some(p) = self.player.and_then(|key| cx.w.player_view(key)).cloned() else {
            return;
        };
        let (y, x) = (m.kind.max_head_y_rot + 20.0, m.max_head_x_rot());
        m.look_at_speed(p.eye, y, x);
        if m.distance_sqr(p.position) < self.stop_distance * self.stop_distance {
            m.nav_stop();
        } else {
            m.nav_move_to_entity(
                cx.w,
                [p.position.x, p.position.y, p.position.z],
                1,
                self.speed,
            );
        }
    }
}

fn look_angles(look: [f64; 3]) -> (f64, f64) {
    let yaw = (-look[0]).atan2(look[2]).to_degrees();
    let pitch = (-look[1]).asin().to_degrees();
    (yaw, pitch)
}
/// BreedGoal: walk to a partner in love and breed after 60 ticks.
#[derive(Clone, Debug)]
pub struct Breed {
    pub speed: f64,
    pub(super) partner: Option<u32>,
    pub(super) love_time: i32,
}
impl Breed {
    pub fn new(speed: f64) -> Self {
        Self {
            speed,
            partner: None,
            love_time: 0,
        }
    }
}
impl Goal for Breed {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | LOOK
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if m.extra.in_love <= 0 {
            return false;
        }
        let species = m.species();
        // `AnimalMakeLove` only starts while `BREED_TARGET` is absent (a
        // hoglin already walking to a remembered partner does not restart
        // for another, and a hit erasing the memory is what lets it start
        // again).
        if species == Species::Hoglin && m.extra.piglin.breed_target.is_some() {
            return false;
        }
        // Wolf.canMate and Cat.canMate: both tame. The sitting pose sits on the
        // partner side only, and only for a wolf (`wolf.isInSittingPose()`), so
        // a tamed mob ordered to sit still walks off to breed.
        let tamable = matches!(species, Species::Wolf | Species::Cat);
        if tamable && !m.extra.tame {
            return false;
        }
        // Mule keeps AbstractHorse.canMate; CamelHusk.canMate and canFallInLove are false.
        if matches!(species, Species::Mule | Species::CamelHusk) {
            return false;
        }
        // TurtleBreedGoal.canUse: not while carrying an egg.
        if species == Species::Turtle && super::super::turtle::has_egg(m) {
            return false;
        }
        let id = m.id;
        // Horses and donkeys breed together (AbstractHorse.canParent: tame).
        // Sniffer.canMate: calm states only.
        let sniffer = species == Species::Sniffer;
        if sniffer && !super::super::sniffer::can_mate_state(m.extra.variant) {
            return false;
        }
        let llama = super::super::llama::is_llama(species);
        let equine = matches!(species, Species::Horse | Species::Donkey) || llama;
        // Camel.canMate asks AbstractHorse.canParent of both sides: not a
        // vehicle or a passenger and at full health (a camel is always tame).
        let camel = species == Species::Camel;
        // AbstractHorse.canParent: tame, an adult, not a vehicle or passenger
        // and at full health.
        if (equine || camel)
            && (!m.extra.tame
                || m.is_baby()
                || m.rider.is_some()
                || m.extra.rider.is_some()
                || m.extra.mount.is_some()
                || m.health < m.attrs.max_health)
        {
            return false;
        }
        self.partner =
            cx.w.nearest(m.position, 8.0, move |s| {
                let same = s.species == species
                    || llama && super::super::llama::is_llama(s.species)
                    || !llama && equine && matches!(s.species, Species::Horse | Species::Donkey);
                s.id != id
                    && same
                    && s.in_love
                    && !s.baby
                    && (!tamable || s.tame)
                    // Wolf.canMate: a sitting wolf is no partner.
                    && !(species == Species::Wolf && s.sitting)
                    // AbstractHorse.canParent of the partner.
                    && (!(equine || camel) || s.tame && !s.ridden && s.health >= s.stats[0] as f32)
                    && (!sniffer || super::super::sniffer::can_mate_state(s.variant))
                    // BreedGoal.getFreePartner: `!potentialPartner.isPanicking()`.
                    && !s.panicking
                    && m.distance_sqr(s.position) <= 64.0
            })
            .map(|s| s.id);
        self.partner.is_some()
    }
    fn start(&mut self, m: &mut Mob, _: &mut Cx) {
        // `AnimalMakeLove.start`: the partner becomes the hoglin's
        // `BREED_TARGET`, the memory its walk then keys on.
        if m.species() == Species::Hoglin {
            m.extra.piglin.breed_target = self.partner;
        }
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.partner
            .and_then(|p| cx.w.seen(p))
            // BreedGoal.canContinueToUse: `!this.partner.isPanicking()`.
            .is_some_and(|s| s.alive && s.in_love && !s.panicking)
            && self.love_time < 60
            // `AnimalMakeLove.canStillUse`: a hoglin's `BREED_TARGET` must
            // still name this partner, so a hit erasing it stops the walk
            // here even though the love timer runs on.
            && (m.species() != Species::Hoglin
                || m.extra.piglin.breed_target == self.partner)
    }
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        // `AnimalMakeLove.stop` erases its own `BREED_TARGET` and its walk.
        if m.species() == Species::Hoglin {
            m.extra.piglin.breed_target = None;
            m.nav_stop();
        }
        self.partner = None;
        self.love_time = 0;
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let Some(p) = self.partner.and_then(|p| cx.w.seen(p)).cloned() else {
            return;
        };
        let x = m.max_head_x_rot();
        m.look_at_speed([p.position.x, p.eye_y, p.position.z], 10.0, x);
        m.nav_move_to_entity(
            cx.w,
            [p.position.x, p.position.y, p.position.z],
            1,
            self.speed,
        );
        self.love_time += 1;
        if self.love_time >= reduced(60) && m.distance_sqr(p.position) < 9.0 {
            let equine = super::super::equine::breed_offspring(m, &p).map(Box::new);
            let parent_variant =
                super::super::draws_parent_variant(m.species()).then(|| m.random.next_boolean());
            let (wolf_voice, experience) = super::super::breeding::voice_and_experience(
                m,
                cx.w,
                equine.is_some() || parent_variant.is_some(),
            );
            m.extra.in_love = 0;
            m.extra.age = 6000;
            // TurtleBreedGoal.breed: the mother carries an egg, not a baby.
            if m.species() == Species::Turtle {
                m.extra.flag = true;
            }
            // Frog.spawnChildFromBreeding: IS_PREGNANT instead of a baby.
            if m.species() == Species::Frog {
                super::super::frog::set_pregnant(m, true);
            }
            cx.events.push(MobEvent::Breed {
                parent: m.id,
                partner: p.id,
                equine,
                parent_variant,
                wolf_voice,
                experience,
            });
        }
    }
}
/// FollowParentGoal.
#[derive(Clone, Debug)]
pub struct FollowParent {
    pub speed: f64,
    parent: Option<u32>,
    recalc: i32,
}
impl FollowParent {
    pub fn new(speed: f64) -> Self {
        Self {
            speed,
            parent: None,
            recalc: 0,
        }
    }
}
impl Goal for FollowParent {
    goal_clone!();
    fn flags(&self) -> u8 {
        0
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if m.extra.age >= 0 {
            return false;
        }
        let species = m.species();
        let pos = m.position;
        let mut best: Option<(u32, f64)> = None;
        // Every position in range puts the box's bottom face in this area.
        let area = Aabb::new(
            Vec3::new(pos.x - 9.0, pos.y - 5.0, pos.z - 9.0),
            Vec3::new(pos.x + 9.0, pos.y + 5.0, pos.z + 9.0),
        );
        for s in cx.w.others_near(area).filter(|s| {
            s.alive
                && s.species == species
                && !s.baby
                && (s.position.x - pos.x).abs() <= 8.0
                && (s.position.y - pos.y).abs() <= 4.0
                && (s.position.z - pos.z).abs() <= 8.0
        }) {
            let d = m.distance_sqr(s.position);
            if best.is_none_or(|b| d <= b.1) {
                best = Some((s.id, d));
            }
        }
        match best {
            Some((id, d)) if d >= 9.0 => {
                self.parent = Some(id);
                true
            }
            _ => false,
        }
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if m.extra.age >= 0 {
            return false;
        }
        let Some(p) = self.parent.and_then(|p| cx.w.seen(p)) else {
            return false;
        };
        let d = m.distance_sqr(p.position);
        p.alive && (9.0..=256.0).contains(&d)
    }
    fn start(&mut self, _: &mut Mob, _: &mut Cx) {
        self.recalc = 0;
    }
    fn stop(&mut self, _: &mut Mob, _: &mut Cx) {
        self.parent = None;
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.recalc -= 1;
        if self.recalc <= 0 {
            self.recalc = reduced(10);
            if let Some(p) = self.parent.and_then(|p| cx.w.seen(p)) {
                let at = [p.position.x, p.position.y, p.position.z];
                m.nav_move_to_entity(cx.w, at, 1, self.speed);
            }
        }
    }
}
/// `FollowMobGoal` `(mob, speed, stopDistance, areaSize)`: follows the first
/// visible mob of another class within `area` blocks and keeps `stop` away
/// from it (a parrot hovers by the other animals).
///
/// Left out: vanilla also backs away when the followed mob's look control
/// wants this mob's position; only another `FollowMobGoal` mob of a different
/// class would look at it, and parrots are the only ones that have the goal.
#[derive(Clone, Debug)]
pub struct FollowMob {
    speed: f64,
    stop: f64,
    area: f64,
    following: Option<u32>,
    recalc: i32,
    old_water: f32,
}
impl FollowMob {
    pub fn new(speed: f64, stop: f32, area: f32) -> Self {
        Self {
            speed,
            stop: f64::from(stop),
            area: f64::from(area),
            following: None,
            recalc: 0,
            old_water: 0.0,
        }
    }
}
impl Goal for FollowMob {
    fn name(&self) -> &'static str {
        "FollowMobGoal"
    }
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | LOOK
    }
    /// `FollowMobGoal.canUse`.
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let species = m.species();
        // `getEntitiesOfClass(Mob, getBoundingBox().inflate(areaSize))`.
        let area = m
            .bounds()
            .inflate(Vec3::new(self.area, self.area, self.area));
        let found =
            cx.w.others_near(area)
                .find(|s| s.species != species && s.bounds.intersects(area) && !s.invisible)
                .map(|s| s.id);
        self.following = found;
        found.is_some()
    }
    /// `FollowMobGoal.canContinueToUse`.
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let Some(at) = self
            .following
            .and_then(|id| cx.w.seen(id))
            .map(|s| s.position)
        else {
            return false;
        };
        !m.ai.nav.is_done() && m.distance_sqr(at) > self.stop * self.stop
    }
    /// `FollowMobGoal.start`.
    fn start(&mut self, m: &mut Mob, _: &mut Cx) {
        self.recalc = 0;
        self.old_water = m.malus(super::super::path::PathType::Water);
        m.set_malus(super::super::path::PathType::Water, 0.0);
    }
    /// `FollowMobGoal.stop`.
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        self.following = None;
        m.nav_stop();
        m.set_malus(super::super::path::PathType::Water, self.old_water);
    }
    /// `FollowMobGoal.tick`.
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let Some((at, eye)) = self
            .following
            .and_then(|id| cx.w.seen(id))
            .map(|s| (s.position, s.eye_y))
        else {
            return;
        };
        if m.extra.leash.is_some() {
            return;
        }
        let max = m.max_head_x_rot();
        m.look_at_speed([at.x, eye, at.z], 10.0, max);
        self.recalc -= 1;
        if self.recalc <= 0 {
            self.recalc = reduced(10);
            let d = m.distance_sqr(at);
            if d > self.stop * self.stop {
                m.nav_move_to_entity(cx.w, [at.x, at.y, at.z], 1, self.speed);
            } else {
                m.nav_stop();
                // `distSqr <= stopDistance` (not squared, as vanilla writes it):
                // too close, so it moves away from the mob.
                if d <= self.stop {
                    let (dx, dz) = (at.x - m.position.x, at.z - m.position.z);
                    m.nav_move_to(
                        cx.w,
                        [m.position.x - dx, m.position.y, m.position.z - dz],
                        self.speed,
                    );
                }
            }
        }
    }
}

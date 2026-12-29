//! `PathNavigation` and its ground, wall-climbing, water-bound, flying and
//! amphibious variants: path creation, waypoint following, corner cutting,
//! stuck detection and path timeouts.
use super::{
    Mob, MobWorld,
    path::{Evaluator, Finder, Path, PathMob, PathNode, PathType},
};
use horizon_core::geometry::Vec3;

enum FoundPath {
    None,
    ReuseCurrent,
    New(Path),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum NavKind {
    #[default]
    Ground,
    WallClimber,
    Water {
        breach: bool,
    },
    Flying,
    /// `AmphibiousPathNavigation` (`Axolotl`, `Drowned`, `Turtle`, and the
    /// `Frog`, whose `FrogPathNavigation.prefersShallowSwimming` costs the
    /// water nodes deeper than ten blocks under sea level.
    Amphibious {
        prefers_shallow: bool,
    },
}
#[derive(Clone, Debug)]
pub struct Navigation {
    pub kind: NavKind,
    pub path: Option<Path>,
    pub speed_modifier: f64,
    tick: i64,
    last_stuck_check: i64,
    last_stuck_pos: Vec3,
    timeout_node: [i32; 3],
    timeout_timer: i64,
    last_timeout_check: i64,
    timeout_limit: f64,
    pub max_distance_to_waypoint: f32,
    delayed_recompute: bool,
    time_last_recompute: i64,
    pub target_pos: Option<[i32; 3]>,
    reach_range: i32,
    pub max_visited_multiplier: f32,
    pub stuck: bool,
    /// Set through [`Mob::set_required_path_length`].
    pub required_path_length: f32,
    /// `PathFinder.maxVisitedNodes`: the base follow range times 16 when the
    /// navigation is made, then [`Mob::update_max_visited_nodes`].
    pub max_visited_nodes: i32,
    pub can_float: bool,
    pub can_open_doors: bool,
    pub can_pass_doors: bool,
    pub can_walk_over_fences: bool,
    /// The path finder costs steps by their horizontal distance only
    /// (`Warden.createNavigation`): see [`Finder::horizontal_step_cost`].
    pub horizontal_step_cost: bool,
    pub avoid_sun: bool,
    pub below_surface: bool,
    /// WallClimberNavigation.pathToPosition
    climb_to: Option<[i32; 3]>,
}
/// A controlling passenger uses the vehicle's actual navigation, but the
/// passenger's private navigation still ticks in Mob.serverAiStep.
#[derive(Clone, Debug)]
pub(super) struct Redirect {
    /// The actual lender, which can be above the rider's immediate mount.
    pub vehicle: u32,
    pub own: Navigation,
    pub body: PathMob,
    pub follow_range: f32,
    pub passenger: bool,
    pub in_liquid: bool,
}
impl Default for Navigation {
    fn default() -> Self {
        Self {
            kind: NavKind::Ground,
            path: None,
            speed_modifier: 0.0,
            tick: 0,
            last_stuck_check: 0,
            last_stuck_pos: Vec3::ZERO,
            timeout_node: [0; 3],
            timeout_timer: 0,
            last_timeout_check: 0,
            timeout_limit: 0.0,
            max_distance_to_waypoint: 0.5,
            delayed_recompute: false,
            time_last_recompute: 0,
            target_pos: None,
            reach_range: 0,
            max_visited_multiplier: 1.0,
            stuck: false,
            required_path_length: 16.0,
            max_visited_nodes: 256,
            can_float: false,
            can_open_doors: false,
            can_pass_doors: true,
            can_walk_over_fences: false,
            horizontal_step_cost: false,
            avoid_sun: false,
            below_surface: false,
            climb_to: None,
        }
    }
}
impl Navigation {
    pub fn is_done(&self) -> bool {
        self.path.as_ref().is_none_or(Path::is_done)
    }
    pub fn is_in_progress(&self) -> bool {
        !self.is_done()
    }
    pub fn stop(&mut self) {
        self.path = None;
    }
    /// Discard level-local pathfinding work while keeping the mob's navigation
    /// settings. Ordinary `stop` keeps the last search for `recomputePath`.
    pub fn reset_for_level_change(&mut self) {
        self.stop();
        self.delayed_recompute = false;
        self.target_pos = None;
        self.climb_to = None;
        self.time_last_recompute = 0;
        self.reset_stuck_timeout();
    }
    /// A mob whose AI step a mod paused (`mobs::ai_pause`) keeps its path,
    /// and `doStuckDetection`'s timeout clock does not count the pause: on
    /// resume it adds one tick, not the paused game time.
    pub(super) fn hold_timeout_clock(&mut self, game_time: i64) {
        if self.path.as_ref().is_some_and(|p| !p.is_done()) {
            self.last_timeout_check = game_time;
        }
    }
    fn reset_stuck_timeout(&mut self) {
        self.timeout_node = [0; 3];
        self.timeout_timer = 0;
        self.timeout_limit = 0.0;
        self.stuck = false;
    }
    fn evaluator(&self) -> Evaluator {
        match self.kind {
            NavKind::Ground | NavKind::WallClimber => Evaluator::Walk,
            NavKind::Water { breach } => Evaluator::Swim { breach },
            NavKind::Flying => Evaluator::Fly,
            NavKind::Amphibious { prefers_shallow } => Evaluator::Amphibious { prefers_shallow },
        }
    }
    pub fn can_cut_corner(t: PathType) -> bool {
        !matches!(
            t,
            PathType::FireInNeighbor | PathType::DamagingInNeighbor | PathType::WalkableDoor
        )
    }
}
/// `LivingEntity.getComfortableFallDistance`: the drop an entity accepts on
/// top of what it was asked for.
fn comfortable_fall_distance(f: f32) -> i32 {
    (f + 3.0).floor() as i32
}
impl Mob {
    /// Resolve a live mob's navigation while a controlling rider is ticking.
    /// The lender's own slot contains a default navigator until the loan ends.
    pub fn navigation_holder<'a>(&'a self, ticking: &'a Mob) -> &'a Mob {
        if ticking
            .ai
            .navigation_redirect
            .as_ref()
            .is_some_and(|loan| loan.vehicle == self.id)
        {
            ticking
        } else {
            self
        }
    }

    /// The body the pathfinder plans for, with `LivingEntity.maxUpStep` from
    /// the mob's own attribute map (`catalog`'s, as [`Mob::max_up_step`]). `difficulty` is the
    /// level's `Difficulty.getId` (0 peaceful to 3 hard), which sets how far a chasing mob
    /// will drop.
    pub fn path_mob(
        &self,
        catalog: &std::sync::Arc<horizon_world::attributes::entity::Catalog>,
        difficulty: u8,
    ) -> PathMob {
        if let Some(redirect) = &self.ai.navigation_redirect {
            return redirect.body.clone();
        }
        PathMob {
            position: self.position,
            width: self.width(),
            height: self.height(),
            on_ground: self.on_ground,
            in_water: self.fluids.in_water,
            max_up_step: self.max_up_step(catalog),
            max_fall_distance: self.max_fall_distance(difficulty),
            malus: self.ai.malus,
            can_float: self.ai.nav.can_float,
            can_open_doors: self.ai.nav.can_open_doors,
            can_pass_doors: self.ai.nav.can_pass_doors,
            can_walk_over_fences: self.ai.nav.can_walk_over_fences,
            stands_on_lava: self.kind.flags.lava_walker,
            home: super::creaking::heart_bound(self)
                .then_some(self.extra.home)
                .flatten(),
        }
    }
    /// `Mob.getMaxFallDistance`, with `Creeper`'s override: a creeper that
    /// has a target falls by its own health, so a full-health one walks off a
    /// 22-block drop instead of 3. Any other mob with a target gives up a
    /// third of its maximum health and `(3 - difficulty) * 4` more: 12 blocks
    /// less on Peaceful, 8 on Easy, 4 on Normal, none on Hard.
    pub fn max_fall_distance(&self, difficulty: u8) -> i32 {
        if self.ai.target.is_none() {
            return comfortable_fall_distance(0.0);
        }
        if self.species() == super::Species::Creeper {
            return comfortable_fall_distance(self.health - 1.0);
        }
        let mut sacrifice = (self.health - self.attrs.max_health * 0.33) as i32;
        sacrifice -= (3 - i32::from(difficulty)) * 4;
        comfortable_fall_distance(sacrifice.max(0) as f32)
    }
    /// `Mob.getPathfindingMalus`: a mob steering a strider reads the
    /// strider's (`Strider.shouldPassengersInheritMalus`), else its own.
    pub fn malus(&self, t: PathType) -> f32 {
        match &self.ai.navigation_redirect {
            Some(r) if r.body.stands_on_lava => r.body.malus(t),
            _ => self.ai.malus[t as usize].unwrap_or_else(|| t.malus()),
        }
    }
    pub fn set_malus(&mut self, t: PathType, v: f32) {
        self.ai.malus[t as usize] = Some(v);
    }
    fn navigation_position(&self) -> Vec3 {
        self.ai
            .navigation_redirect
            .as_ref()
            .map_or(self.position, |r| r.body.position)
    }
    fn navigation_height(&self) -> f32 {
        self.ai
            .navigation_redirect
            .as_ref()
            .map_or_else(|| self.height(), |r| r.body.height)
    }
    fn navigation_in_water(&self) -> bool {
        self.ai
            .navigation_redirect
            .as_ref()
            .map_or(self.fluids.in_water, |r| r.body.in_water)
    }
    /// PathNavigation.getMaxPathLength.
    fn max_path_length(&self) -> f32 {
        self.ai
            .navigation_redirect
            .as_ref()
            .map_or(self.attrs.follow_range as f32, |r| r.follow_range)
            .max(self.ai.nav.required_path_length)
    }
    /// `PathNavigation.updatePathfinderMaxVisitedNodes`: after a follow range
    /// change and a new required path length.
    pub fn update_max_visited_nodes(&mut self) {
        self.ai.nav.max_visited_nodes = (self.max_path_length() * 16.0).floor() as i32;
    }
    /// `PathNavigation.setRequiredPathLength`.
    pub fn set_required_path_length(&mut self, length: f32) {
        self.ai.nav.required_path_length = length;
        self.update_max_visited_nodes();
    }
    fn can_update_path(&self) -> bool {
        match self.ai.nav.kind {
            // GroundPathNavigation.canUpdatePath: onGround() || isInLiquid() ||
            // isPassenger(). A mob riding a vehicle keeps making and following
            // paths where it sits (`create_path_raw` and `recompute_path` refuse
            // without this).
            NavKind::Ground | NavKind::WallClimber => {
                self.ai.navigation_redirect.as_ref().map_or_else(
                    || self.on_ground || self.is_in_liquid() || self.extra.mount.is_some(),
                    |r| r.body.on_ground || r.in_liquid || r.passenger,
                )
            }
            NavKind::Water { breach } => {
                breach
                    || self
                        .ai
                        .navigation_redirect
                        .as_ref()
                        .map_or_else(|| self.is_in_liquid(), |r| r.in_liquid)
            }
            NavKind::Flying | NavKind::Amphibious { .. } => true,
        }
    }
    fn temp_mob_pos(&self, w: &MobWorld) -> Vec3 {
        match self.ai.nav.kind {
            NavKind::Ground | NavKind::WallClimber => Vec3::new(
                self.navigation_position().x,
                f64::from(self.surface_y(w)),
                self.navigation_position().z,
            ),
            NavKind::Water { .. } | NavKind::Amphibious { .. } => Vec3::new(
                self.navigation_position().x,
                self.navigation_position().y + f64::from(self.navigation_height()) * 0.5,
                self.navigation_position().z,
            ),
            NavKind::Flying => self.navigation_position(),
        }
    }
    fn surface_y(&self, w: &MobWorld) -> i32 {
        let (x, z) = (
            self.navigation_position().x.floor() as i32,
            self.navigation_position().z.floor() as i32,
        );
        if self.navigation_in_water() && self.ai.nav.can_float {
            let mut y = self.navigation_position().y.floor() as i32;
            let start = y;
            let mut steps = 0;
            while w.facts.get(w.world.block(x, y, z)).fluid == crate::blocks::Fluid::Water {
                y += 1;
                steps += 1;
                if steps > 16 {
                    return start;
                }
            }
            y
        } else {
            (self.navigation_position().y + 0.5).floor() as i32
        }
    }
    /// GroundPathNavigation.findSurfacePosition.
    fn surface_position(&self, w: &MobWorld, mut p: [i32; 3]) -> [i32; 3] {
        let shape = w.world.shape;
        let min_y = shape.min_y;
        let max_y = shape.max_y() - 1;
        let air = |p: [i32; 3]| {
            !shape.contains_y(p[1]) || w.facts.is_air(w.world.block(p[0], p[1], p[2]))
        };
        let solid = |p: [i32; 3]| shape.contains_y(p[1]) && w.solid(p[0], p[1], p[2]);
        if air(p) {
            let mut q = [p[0], (p[1] - 1).min(max_y), p[2]];
            while q[1] >= min_y && air(q) {
                q[1] -= 1;
            }
            if q[1] >= min_y {
                return [q[0], q[1] + 1, q[2]];
            }
            q[1] = (p[1] + 1).max(min_y);
            while q[1] <= max_y && air(q) {
                q[1] += 1;
            }
            p = q;
        }
        if !solid(p) {
            return p;
        }
        let mut q = [p[0], p[1] + 1, p[2]];
        while q[1] <= max_y && solid(q) {
            q[1] += 1;
        }
        q
    }
    fn path_search_ready(&self, w: &MobWorld) -> bool {
        if self.navigation_position().y < f64::from(w.world.bottom_y()) {
            return false;
        }
        self.can_update_path()
    }

    fn path_finder<'a, 'w>(&self, w: &'a MobWorld<'w>, body: &'a PathMob) -> (Finder<'a, 'w>, i32) {
        let nav = &self.ai.nav;
        let max_visited = (nav.max_visited_nodes as f32 * nav.max_visited_multiplier) as i32;
        let finder =
            Finder::new(w, body, nav.evaluator()).horizontal_step_cost(nav.horizontal_step_cost);
        (finder, max_visited)
    }

    fn create_path_raw_found(
        &mut self,
        w: &MobWorld,
        targets: &[[i32; 3]],
        reach: i32,
        max_len: f32,
    ) -> FoundPath {
        if targets.is_empty() || !self.path_search_ready(w) {
            return FoundPath::None;
        }
        if let (Some(path), Some(tp)) = (&self.ai.nav.path, self.ai.nav.target_pos)
            && !path.is_done()
            && targets.contains(&tp)
        {
            return FoundPath::ReuseCurrent;
        }
        let pm = self.path_mob(w.attributes, w.difficulty.id);
        let (finder, max_visited) = self.path_finder(w, &pm);
        let path = finder
            .with_random(&mut self.random)
            .find(targets, max_len, reach, max_visited);
        if let Some(p) = &path {
            self.ai.nav.target_pos = Some(p.target);
            self.ai.nav.reach_range = reach;
            self.ai.nav.reset_stuck_timeout();
        }
        match path {
            Some(p) => FoundPath::New(p),
            None => FoundPath::None,
        }
    }
    pub(super) fn create_path_raw(
        &mut self,
        w: &MobWorld,
        targets: &[[i32; 3]],
        reach: i32,
        max_len: f32,
    ) -> Option<Path> {
        match self.create_path_raw_found(w, targets, reach, max_len) {
            FoundPath::None => None,
            FoundPath::ReuseCurrent => self.ai.nav.path.clone(),
            FoundPath::New(p) => Some(p),
        }
    }
    fn path_target(&self, w: &MobWorld, p: [i32; 3]) -> Option<[i32; 3]> {
        if matches!(self.ai.nav.kind, NavKind::Ground | NavKind::WallClimber) {
            if !w.world.loaded(p[0], p[2]) {
                return None;
            }
            if !self.ai.nav.below_surface {
                return Some(self.surface_position(w, p));
            }
        }
        Some(p)
    }

    fn create_path_to_found(&mut self, w: &MobWorld, p: [i32; 3], reach: i32) -> FoundPath {
        let Some(target) = self.path_target(w, p) else {
            return FoundPath::None;
        };
        if self.ai.nav.kind == NavKind::WallClimber {
            self.ai.nav.climb_to = Some(p);
        }
        let max = self.max_path_length();
        self.create_path_raw_found(w, &[target], reach, max)
    }

    /// A mod's independent search. Reusing the running path could answer a
    /// different reach or return the mod's own supplied nodes. In particular,
    /// do not change a wall climber's aim, the recompute target or the stuck
    /// timer, and let a small flyer try starts on a copy of its random stream.
    pub fn preview_path_to(&self, w: &MobWorld, p: [i32; 3], reach: i32) -> Option<Path> {
        let target = self.path_target(w, p)?;
        if !self.path_search_ready(w) {
            return None;
        }
        let body = self.path_mob(w.attributes, w.difficulty.id);
        let (finder, max_visited) = self.path_finder(w, &body);
        let mut random = self.random.clone();
        finder.with_random(&mut random).find(
            &[target],
            self.max_path_length(),
            reach,
            max_visited.min(4096),
        )
    }

    /// PathNavigation.createPath(BlockPos, reach) with the ground surface search.
    pub fn create_path_to(&mut self, w: &MobWorld, p: [i32; 3], reach: i32) -> Option<Path> {
        match self.create_path_to_found(w, p, reach) {
            FoundPath::None => None,
            FoundPath::ReuseCurrent => self.ai.nav.path.clone(),
            FoundPath::New(p) => Some(p),
        }
    }
    /// PathNavigation.createPath(Set<BlockPos>, reach): the nearest of
    /// several targets, without the ground surface search.
    pub fn create_path_to_any(
        &mut self,
        w: &MobWorld,
        targets: &[[i32; 3]],
        reach: i32,
    ) -> Option<Path> {
        let max = self.max_path_length();
        self.create_path_raw(w, targets, reach, max)
    }
    /// PathNavigation.createPath(Entity, reach).
    pub fn create_path_to_entity(
        &mut self,
        w: &MobWorld,
        at: [f64; 3],
        reach: i32,
    ) -> Option<Path> {
        let p = [
            at[0].floor() as i32,
            at[1].floor() as i32,
            at[2].floor() as i32,
        ];
        self.create_path_to(w, p, reach)
    }
    fn nav_apply_found_path(&mut self, w: &MobWorld, found: FoundPath, speed: f64) -> bool {
        // `PathNavigation.moveTo(Path, speed)`: the stuck check restarts only
        // when the new path actually replaces the old one.
        let mut replaced = false;
        match found {
            FoundPath::None => {
                self.ai.nav.path = None;
                return false;
            }
            FoundPath::ReuseCurrent => {}
            FoundPath::New(path) => {
                if !path.same_as(self.ai.nav.path.as_ref()) {
                    self.ai.nav.path = Some(path);
                    replaced = true;
                }
            }
        }
        if self.ai.nav.is_done() {
            return false;
        }
        self.trim_path(w);
        if self.ai.nav.path.as_ref().is_none_or(|p| p.nodes.is_empty()) {
            return false;
        }
        self.ai.nav.speed_modifier = speed;
        if replaced {
            self.ai.nav.last_stuck_check = self.ai.nav.tick;
            self.ai.nav.last_stuck_pos = self.temp_mob_pos(w);
        }
        true
    }
    /// `PathNavigation.moveTo(Path, speed)`: `trimPath` runs before the
    /// node count is checked, so a path the trim empties is refused.
    pub fn nav_move_to_path(&mut self, w: &MobWorld, path: Option<Path>, speed: f64) -> bool {
        self.nav_apply_found_path(
            w,
            match path {
                Some(p) => FoundPath::New(p),
                None => FoundPath::None,
            },
            speed,
        )
    }
    /// `PathNavigation.moveTo(Path, speed)` for a path a mod computed
    /// (`MobRef::move_to_path`): each position is floored to its block and
    /// classified here, one cached static lookup per node, then the path is
    /// trimmed and followed exactly as `moveTo(Path)` follows an engine path.
    ///
    /// As in vanilla `moveTo(Path, speed)`, this leaves `target_pos` and
    /// `reach_range` untouched: they keep whatever the navigation's last search
    /// left. A block change near the path keeps the supplied path when there
    /// was no earlier search, and re-searches to that last searched target
    /// otherwise. The stuck check and the per-node timeout still drop it as
    /// they drop any path.
    pub fn nav_move_to_supplied(&mut self, w: &MobWorld, nodes: &[[f64; 3]], speed: f64) -> bool {
        let nodes: Vec<PathNode> = nodes
            .iter()
            .map(|at| PathNode {
                x: at[0].floor() as i32,
                y: at[1].floor() as i32,
                z: at[2].floor() as i32,
                // Replaced by the engine's classification below.
                kind: PathType::Blocked,
            })
            .collect();
        let target = nodes.last().map_or([0; 3], |n| [n.x, n.y, n.z]);
        let mut path = Path {
            nodes,
            next: 0,
            target,
            dist_to_target: 0.0,
            reached: true,
        };
        self.classify_path_nodes(w, &mut path);
        self.nav_move_to_path(w, Some(path), speed)
    }
    /// Classify every node of a supplied path, through this mob's navigation
    /// evaluator and the world's cached classification. The result is
    /// information for the follower (the corner-cut rule), never a filter.
    fn classify_path_nodes(&self, w: &MobWorld, path: &mut Path) {
        if path.nodes.is_empty() {
            return;
        }
        let body = self.path_mob(w.attributes, w.difficulty.id);
        let finder = Finder::new(w, &body, self.ai.nav.evaluator());
        for node in &mut path.nodes {
            node.kind = finder.path_type_at(node.x, node.y, node.z);
        }
    }
    /// PathNavigation.moveTo(x, y, z, speed): a path to the containing block.
    pub fn nav_move_to(&mut self, w: &MobWorld, at: [f64; 3], speed: f64) -> bool {
        let p = [
            at[0].floor() as i32,
            at[1].floor() as i32,
            at[2].floor() as i32,
        ];
        let found = self.create_path_to_found(w, p, 1);
        self.nav_apply_found_path(w, found, speed)
    }
    pub fn nav_move_to_entity(
        &mut self,
        w: &MobWorld,
        at: [f64; 3],
        reach: i32,
        speed: f64,
    ) -> bool {
        let p = [
            at[0].floor() as i32,
            at[1].floor() as i32,
            at[2].floor() as i32,
        ];
        let found = self.create_path_to_found(w, p, reach);
        if self.ai.nav.kind == NavKind::WallClimber && matches!(found, FoundPath::None) {
            // WallClimberNavigation.moveTo(Entity): climb straight towards it.
            self.ai.nav.climb_to = Some(p);
            self.ai.nav.speed_modifier = speed;
            return true;
        }
        !matches!(found, FoundPath::None) && self.nav_apply_found_path(w, found, speed)
    }
    pub fn nav_stop(&mut self) {
        self.ai.nav.path = None;
    }
    /// `PathNavigation.recomputePath`: only the cooldown or inability to
    /// update the path defers the search to a navigation tick.
    pub fn recompute_path(&mut self, w: &MobWorld) {
        self.recompute_path_at(w, w.game_time);
    }
    // A write can precede the clock advance that starts this creature pass.
    pub(super) fn recompute_path_at(&mut self, w: &MobWorld, time: i64) {
        if time - self.ai.nav.time_last_recompute <= 20 || !self.can_update_path() {
            self.ai.nav.delayed_recompute = true;
        } else if let Some(t) = self.ai.nav.target_pos {
            self.ai.nav.path = None;
            let reach = self.ai.nav.reach_range;
            self.ai.nav.path = self.create_path_to(w, t, reach);
            self.ai.nav.time_last_recompute = time;
            self.ai.nav.delayed_recompute = false;
        }
    }
    /// `PathNavigation.trimPath` for cauldrons, then
    /// `GroundPathNavigation.trimPath` with `avoidSun`: a mob that is out of the
    /// sun keeps only the nodes before the first one the sky sees.
    fn trim_path(&mut self, w: &MobWorld) {
        // `PathNavigation.trimPath` asks the cauldrons tag about every node.
        // The tag lookup is done once here and a state's answer remembered
        // for the call (the world does not change during it): most nodes
        // stand in the same state, usually air, so this avoids a string
        // hash per node. Without the tag nothing is raised.
        if let Some(cauldrons) = w.block_tags.get("minecraft:cauldrons")
            && let Some(path) = &mut self.ai.nav.path
        {
            let mut seen: [(u32, bool); 4] = [(u32::MAX, false); 4];
            path.raise_cauldron_nodes(|x, y, z| {
                let state = w.world.block(x, y, z);
                if let Some(&(_, hit)) = seen.iter().find(|(s, _)| *s == state.0) {
                    return hit;
                }
                let hit = cauldrons.contains(&*w.facts.get(state).name);
                seen.copy_within(0..3, 1);
                seen[0] = (state.0, hit);
                hit
            });
        }
        if !self.ai.nav.avoid_sun
            || !matches!(self.ai.nav.kind, NavKind::Ground | NavKind::WallClimber)
        {
            return;
        }
        let at = [
            self.navigation_position().x.floor() as i32,
            (self.navigation_position().y + 0.5).floor() as i32,
            self.navigation_position().z.floor() as i32,
        ];
        if w.can_see_sky(at[0], at[1], at[2]) {
            return;
        }
        if let Some(path) = &mut self.ai.nav.path
            && let Some(i) = path.nodes.iter().position(|n| w.can_see_sky(n.x, n.y, n.z))
        {
            path.nodes.truncate(i);
        }
    }
    /// `PathNavigation.shouldRecomputePath`: a block changed at `pos` near the
    /// middle of what is left of the path.
    pub fn should_recompute_path(&self, pos: [i32; 3]) -> bool {
        let nav = &self.ai.nav;
        if nav.delayed_recompute {
            return false;
        }
        let Some(path) = nav.path.as_ref().filter(|p| !p.is_done()) else {
            return false;
        };
        let Some(end) = path.nodes.last() else {
            return false;
        };
        let middle = Vec3::new(
            (f64::from(end.x) + self.navigation_position().x) / 2.0,
            (f64::from(end.y) + self.navigation_position().y) / 2.0,
            (f64::from(end.z) + self.navigation_position().z) / 2.0,
        );
        super::doors::closer_to_center(pos, middle, (path.nodes.len() - path.next) as f64)
    }
    /// Tick the private field while goal access is redirected to the vehicle.
    pub fn nav_tick(&mut self, w: &MobWorld) {
        let mut redirect = self.ai.navigation_redirect.take();
        if let Some(r) = &mut redirect {
            std::mem::swap(&mut self.ai.nav, &mut r.own);
        }
        self.tick_own_navigation(w);
        if let Some(r) = &mut redirect {
            std::mem::swap(&mut self.ai.nav, &mut r.own);
        }
        self.ai.navigation_redirect = redirect;
    }
    /// PathNavigation.tick.
    fn tick_own_navigation(&mut self, w: &MobWorld) {
        self.ai.nav.tick += 1;
        if self.ai.nav.delayed_recompute {
            self.recompute_path(w);
        }
        if self.ai.nav.kind == NavKind::WallClimber && self.ai.nav.is_done() {
            if let Some(t) = self.ai.nav.climb_to {
                let width = f64::from(self.width());
                let center = |p: [i32; 3]| {
                    let (dx, dy, dz) = (
                        f64::from(p[0]) + 0.5 - self.position.x,
                        f64::from(p[1]) + 0.5 - self.position.y,
                        f64::from(p[2]) + 0.5 - self.position.z,
                    );
                    dx * dx + dy * dy + dz * dz < width * width
                };
                let same_level = [t[0], self.position.y.floor() as i32, t[2]];
                if !center(t) && (self.position.y <= f64::from(t[1]) || !center(same_level)) {
                    let speed = self.ai.nav.speed_modifier;
                    self.ai.mov.set_wanted(
                        f64::from(t[0]),
                        f64::from(t[1]),
                        f64::from(t[2]),
                        speed,
                    );
                } else {
                    self.ai.nav.climb_to = None;
                }
            }
            return;
        }
        if self.ai.nav.is_done() {
            return;
        }
        // The box width cannot change during this tick: following and the
        // wanted-position read below share the one computation.
        let width = self.width();
        if self.can_update_path() {
            self.follow_the_path(w, width);
        } else if let Some(path) = &self.ai.nav.path
            && !path.is_done()
        {
            let mob = self.temp_mob_pos(w);
            let pos = path.entity_pos_at(path.next, width);
            let advance = match self.ai.nav.kind {
                NavKind::Flying => {
                    self.position.x.floor() == pos.x.floor()
                        && self.position.y.floor() == pos.y.floor()
                        && self.position.z.floor() == pos.z.floor()
                }
                _ => {
                    mob.y > pos.y
                        && !self.on_ground
                        && mob.x.floor() == pos.x.floor()
                        && mob.z.floor() == pos.z.floor()
                }
            };
            if advance {
                if let Some(p) = &mut self.ai.nav.path {
                    p.advance();
                }
                // `advancePath` restarts the stuck check at the mob's spot.
                self.ai.nav.last_stuck_check = self.ai.nav.tick;
                self.ai.nav.last_stuck_pos = mob;
            }
        }
        if let Some(path) = &self.ai.nav.path
            && !path.is_done()
        {
            let target = path.entity_pos_at(path.next, width);
            let y = match self.ai.nav.kind {
                NavKind::Ground | NavKind::WallClimber => {
                    let (bx, by, bz) = (
                        target.x.floor() as i32,
                        target.y.floor() as i32,
                        target.z.floor() as i32,
                    );
                    // The block below the node, read once for both the air
                    // test and its floor height (`WalkNodeEvaluator
                    // .getFloorLevel` reads the same block).
                    let below = by.saturating_sub(1);
                    let state = w.world.block(bx, below, bz);
                    if w.facts.is_air(state) {
                        target.y
                    } else {
                        f64::from(below) + f64::from(w.data.state(state).top)
                    }
                }
                _ => target.y,
            };
            let speed = self.ai.nav.speed_modifier;
            self.ai.mov.set_wanted(target.x, y, target.z, speed);
        }
    }
    fn follow_the_path(&mut self, w: &MobWorld, width: f32) {
        let mob_pos = self.temp_mob_pos(w);
        self.ai.nav.max_distance_to_waypoint = if width > 0.75 {
            width / 2.0
        } else {
            0.75 - width / 2.0
        };
        let vertical = match self.ai.nav.kind {
            NavKind::Water { .. } => 0.5,
            _ => 1.0,
        };
        let Some(path) = &self.ai.nav.path else {
            return;
        };
        let n = path.next_node();
        let xd = (self.position.x - (f64::from(n.x) + 0.5)).abs();
        let yd = (self.position.y - f64::from(n.y)).abs();
        let zd = (self.position.z - (f64::from(n.z) + 0.5)).abs();
        let max = f64::from(self.ai.nav.max_distance_to_waypoint);
        let close = xd < max && zd < max && yd < vertical;
        let advanced = close
            || Navigation::can_cut_corner(n.kind)
                && self.should_target_next_node(w, mob_pos, width);
        if advanced && let Some(p) = &mut self.ai.nav.path {
            p.advance();
            // `advancePath` restarts the stuck check at the mob's spot.
            self.ai.nav.last_stuck_check = self.ai.nav.tick;
            self.ai.nav.last_stuck_pos = mob_pos;
        }
        self.do_stuck_detection(w, mob_pos);
    }
    // Vanilla's NaN-sensitive `!(a < b)` form.
    #[allow(clippy::neg_cmp_op_on_partial_ord)]
    fn should_target_next_node(&self, w: &MobWorld, mob: Vec3, width: f32) -> bool {
        let Some(path) = &self.ai.nav.path else {
            return false;
        };
        if path.next + 1 >= path.nodes.len() {
            return false;
        }
        let n = path.nodes[path.next];
        let current = Vec3::new(f64::from(n.x) + 0.5, f64::from(n.y), f64::from(n.z) + 0.5);
        let d = |a: Vec3, b: Vec3| (a.x - b.x).powi(2) + (a.y - b.y).powi(2) + (a.z - b.z).powi(2);
        if d(mob, current) >= 4.0 {
            return false;
        }
        if self.can_move_directly(w, mob, path.entity_pos_at(path.next, width)) {
            return true;
        }
        let m = path.nodes[path.next + 1];
        let next = Vec3::new(f64::from(m.x) + 0.5, f64::from(m.y), f64::from(m.z) + 0.5);
        let to_current = Vec3::new(current.x - mob.x, current.y - mob.y, current.z - mob.z);
        let to_next = Vec3::new(next.x - mob.x, next.y - mob.y, next.z - mob.z);
        let (cs, ns) = (to_current.length_squared(), to_next.length_squared());
        if !(ns < cs) && !(cs < 0.5) {
            return false;
        }
        // The sign of the normalized dot product is the sign of the plain
        // dot product (both lengths are positive here), and the two forms
        // can only disagree within a few ulps of the term sum: when the
        // plain dot is clear of that by a wide margin its sign is the
        // normalized sign, bit for bit. Near zero, and for the lengths
        // `normalize` sends to the zero vector, keep the original form.
        let (px, py, pz) = (
            to_current.x * to_next.x,
            to_current.y * to_next.y,
            to_current.z * to_next.z,
        );
        let dot = px + py + pz;
        let terms = px.abs() + py.abs() + pz.abs();
        if cs > 4.0e-10 && ns > 4.0e-10 && dot.abs() > 1.0e-12 * terms {
            return dot < 0.0;
        }
        let a = to_current.normalize();
        let b = to_next.normalize();
        a.x * b.x + a.y * b.y + a.z * b.z < 0.0
    }
    fn can_move_directly(&self, w: &MobWorld, from: Vec3, to: Vec3) -> bool {
        match self.ai.nav.kind {
            NavKind::Flying => w.clear_between(
                from,
                Vec3::new(to.x, to.y + f64::from(self.height()) * 0.5, to.z),
                true,
            ),
            NavKind::Water { .. } => w.clear_between(
                from,
                Vec3::new(to.x, to.y + f64::from(self.height()) * 0.5, to.z),
                false,
            ),
            NavKind::Amphibious { .. } if self.is_in_liquid() => w.clear_between(
                from,
                Vec3::new(to.x, to.y + f64::from(self.height()) * 0.5, to.z),
                false,
            ),
            _ => false,
        }
    }
    fn do_stuck_detection(&mut self, w: &MobWorld, mob: Vec3) {
        let speed = self.ai.speed;
        let nav = &mut self.ai.nav;
        if nav.tick - nav.last_stuck_check > 100 {
            let effective = if speed >= 1.0 { speed } else { speed * speed };
            let threshold = f64::from(effective * 100.0 * 0.25);
            let d = (mob.x - nav.last_stuck_pos.x).powi(2)
                + (mob.y - nav.last_stuck_pos.y).powi(2)
                + (mob.z - nav.last_stuck_pos.z).powi(2);
            if d < threshold * threshold {
                nav.stuck = true;
                nav.path = None;
            } else {
                nav.stuck = false;
            }
            nav.last_stuck_check = nav.tick;
            nav.last_stuck_pos = mob;
        }
        if let Some(path) = &nav.path
            && !path.is_done()
        {
            let n = path.next_node();
            let pos = [n.x, n.y, n.z];
            if pos == nav.timeout_node {
                nav.timeout_timer += w.game_time - nav.last_timeout_check;
            } else {
                nav.timeout_node = pos;
                let c = Vec3::new(f64::from(n.x) + 0.5, f64::from(n.y), f64::from(n.z) + 0.5);
                let dist =
                    ((mob.x - c.x).powi(2) + (mob.y - c.y).powi(2) + (mob.z - c.z).powi(2)).sqrt();
                nav.timeout_limit = if speed > 0.0 {
                    dist / f64::from(speed) * 20.0
                } else {
                    0.0
                };
            }
            if nav.timeout_limit > 0.0 && nav.timeout_timer as f64 > nav.timeout_limit * 3.0 {
                nav.reset_stuck_timeout();
                nav.path = None;
            }
            nav.last_timeout_check = w.game_time;
        }
    }
    /// PathNavigation.isStableDestination for the mob's navigation.
    pub fn stable_destination(&self, w: &MobWorld, p: [i32; 3]) -> bool {
        if self.species() == super::Species::Bee {
            return super::bee::stable_destination(w, p);
        }
        if self.species() == super::Species::Turtle
            && let Some(stable) = super::turtle::stable_destination(self, w, p)
        {
            return stable;
        }
        // StriderPathNavigation: lava too, also for the mob steering the
        // strider (`Mob.getNavigation` is then the strider's).
        let lava_walker = self
            .ai
            .navigation_redirect
            .as_ref()
            .map_or(self.kind.flags.lava_walker, |r| r.body.stands_on_lava);
        if lava_walker && w.block_name(p[0], p[1], p[2]) == "minecraft:lava" {
            return true;
        }
        match self.ai.nav.kind {
            NavKind::Ground | NavKind::WallClimber => {
                w.facts
                    .get(w.world.block(p[0], p[1] - 1, p[2]))
                    .solid_render
            }
            NavKind::Water { .. } => !w.facts.get(w.world.block(p[0], p[1], p[2])).solid_render,
            NavKind::Flying => {
                w.data.state(w.world.block(p[0], p[1], p[2])).flags & super::data::STURDY_TOP != 0
            }
            NavKind::Amphibious { .. } => !w.facts.is_air(w.world.block(p[0], p[1] - 1, p[2])),
        }
    }
}

#[cfg(test)]
mod recompute_tests {
    use super::*;
    use crate::mobs::path::{Path, PathNode, PathType};

    fn walker() -> Mob {
        let kind = crate::mobs::sensor_scan_tests::kind();
        Mob::new(1, kind, Vec3::new(0.5, 0.0, 0.5), 0.0)
    }
    fn straight(len: i32) -> Path {
        Path {
            nodes: (0..len)
                .map(|x| PathNode {
                    x,
                    y: 0,
                    z: 0,
                    kind: PathType::Walkable,
                })
                .collect(),
            next: 0,
            target: [len - 1, 0, 0],
            dist_to_target: 0.0,
            reached: true,
        }
    }

    /// `PathNavigation.shouldRecomputePath`: a block within (nodes left) of the
    /// middle of the way to the path's end, and nothing while a recompute waits.
    #[test]
    fn a_change_near_the_middle_of_the_path_asks_for_a_recompute() {
        let mut m = walker();
        assert!(!m.should_recompute_path([5, 0, 0]), "no path");
        m.ai.nav.path = Some(straight(11));
        // The middle of (10, 0, 0) and (0.5, 0, 0.5) is about (5.25, 0, 0.25);
        // 11 nodes are left.
        assert!(m.should_recompute_path([5, 0, 0]));
        assert!(m.should_recompute_path([5, 5, 0]));
        assert!(!m.should_recompute_path([5, 12, 0]), "too far");
        assert!(!m.should_recompute_path([-9, 0, 0]), "behind the mob");
        m.ai.nav.delayed_recompute = true;
        assert!(
            !m.should_recompute_path([5, 0, 0]),
            "one is already waiting"
        );
        m.ai.nav.delayed_recompute = false;
        m.ai.nav.path.as_mut().unwrap().next = 11;
        assert!(!m.should_recompute_path([5, 0, 0]), "the path is done");
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod supplied_path_tests;

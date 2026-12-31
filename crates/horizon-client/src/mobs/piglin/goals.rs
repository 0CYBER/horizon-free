use super::*;

pub fn register_piglin(m: &mut Mob) {
    // `AbstractPiglin.<init>`: a piglin's navigation opens doors.
    m.ai.nav.can_open_doors = true;
    let g = &mut m.ai.goals;
    // `PiglinAi` has no `FloatGoal`: a piglin sinks in water.
    // `PiglinAi.initCoreActivity`: `InteractWithDoor.create()`.
    g.add(0, crate::mobs::doors::InteractWithDoor::default());
    g.add(1, Admire);
    g.add(1, AdmireSeen);
    // `PiglinAi.initRetreatActivity`: `SetWalkTargetAwayFrom.entity(AVOID_TARGET, 1.0, 12, true)`.
    g.add(2, WalkAway::retreat(1.0, 12.0, true));
    // Registered before the spawn weapon is equipped, so the goal checks the
    // held item itself (it only starts while a crossbow is in the main hand).
    g.add(3, crate::mobs::illager::crossbow_goal(1.0, 8.0));
    g.add(3, BackUpIfTooClose);
    // `PiglinAi.initFightActivity`: the spear behaviours come before the melee
    // one, which is `create(20)`.
    g.add(3, crate::mobs::spear_use::PiglinSpear::new());
    g.add(
        3,
        crate::mobs::spear_use::NoMeleeWithSpear(FightMelee::default()),
    );
    g.add(4, NotRiding(PiglinAvoidRepellent));
    g.add(4, GoToWantedItem);
    g.add(4, Celebrate);
    // `PiglinAi.createIdleMovementBehaviors`: `InteractWith.of(PIGLIN, 8,
    // INTERACTION_TARGET, 0.6, 2)` ahead of the plain stroll.
    g.add(5, NotRiding(BruteVisit::new(Species::Piglin)));
    // The idle movement behaviours are one weighted `RunOne` in vanilla
    // (stroll 2 / look-target walk 2 / do nothing 1, plus the InteractWith
    // visit): modelled by `IdleMovement`, not a fixed goal order.
    g.add(
        5,
        NotRiding(IdleMovement::new(
            Stroll::avoiding_water(0.6),
            WalkToLookTarget::new(0.6, true),
            i64::from(m.id),
        )),
    );
    g.add(5, LookAtLoved);
    g.add(6, LookAtPlayer::new(8.0));
    g.add(7, RandomLookAround::default());
    // No `alert()`: `piglin_hurt` calls the others (`PiglinAi.broadcastAngerTarget`),
    // and only the adults. A baby never fights a player.
    let mut hurt = HurtByTarget::new();
    hurt.ignore = vec![Species::Piglin, Species::PiglinBrute];
    m.ai.targets.add(1, hurt);
    // `PiglinAi.findNearestValidAttackTarget`, in its order: the `ANGRY_AT`
    // mob or player and the universal-anger player, then a nemesis, then a
    // player not wearing gold.
    m.ai.targets.add(2, AngryTarget::new(piglin_angry_branch));
    m.ai.targets.add(3, NemesisTarget::new());
    m.ai.targets
        .add(4, NearestTarget::player(true).when(piglin_gold_less_player));
    m.ai.targets.add(5, HuntHoglin::default());
    delay_sensors(m);
}
/// `StartHuntingHoglin`: an adult piglin that is not angry, has not hunted
/// recently and sees no adult piglin that has, goes for the nearest adult
/// hoglin it sees; then it and the adult piglins near it wait before the next
/// hunt, and the others join in (`broadcastAngerTarget`).
#[derive(Clone, Debug)]
pub(super) struct HuntHoglin {
    pub(super) found: Option<u32>,
    pub(super) st: TargetState,
}
impl Default for HuntHoglin {
    fn default() -> Self {
        let mut st = TargetState::default();
        st.unseen_memory = 60;
        Self { found: None, st }
    }
}
impl Goal for HuntHoglin {
    goal_clone!();
    fn flags(&self) -> u8 {
        TARGET
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if m.is_baby()
            || m.extra.piglin.hunted_recently()
            || m.extra.anger > 0
            || m.ai.target.is_some()
            || m.extra.piglin.activity == Activity::Avoid
            || m.extra.piglin.cannot_hunt
        {
            return false;
        }
        let range = m.attrs.follow_range;
        let pos = Vec3::new(m.position.x, m.eye_y(), m.position.z);
        let id = m.id;
        // A gold farm holds no hoglin at all: the crowd of piglins is asked only when there is
        // one to hunt, and only hoglins are `huntable`.
        let hoglin = &[Species::Hoglin];
        if cx
            .w
            .nearest_species(pos, range, hoglin, |s| s.huntable)
            .is_none()
        {
            return false;
        }
        if cx.w.any_nearby(pos, range, |s| {
            s.id != id && s.species == Species::Piglin && !s.baby && s.hunted_recently
        }) {
            return false;
        }
        // PiglinSpecificSensor: only a hoglin that `canBeHunted`.
        self.found =
            cx.w.nearest_species(pos, range, hoglin, |s| {
                s.huntable
                    && m.distance_sqr(s.position) <= range * range
                    && m.sees(cx.w, Who::Mob(s.id))
            })
            .map(|s| s.id);
        self.found.is_some()
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        target_continue(&mut self.st, true, m, cx)
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        let Some(hoglin) = self.found else { return };
        let crate::mobs::TargetChange::Set(Some(target)) =
            cx.w.change_target(m, true, Some(Who::Mob(hoglin)))
        else {
            return;
        };
        m.ai.target = Some(target);
        // `StartHuntingHoglin`: `setAngerTarget` on the hoglin (which also
        // bars the next hunt while the anger stands, like `ANGRY_AT`).
        let target_species = match target {
            Who::Mob(id) => cx.w.seen(id).map(|s| s.species),
            Who::Player => None,
        };
        set_anger_target(
            m,
            target,
            (target_species == Some(Species::Hoglin)).then(|| cx.level.random()),
        );
        // StartHuntingHoglin explicitly renews the hunter's wait after
        // setAngerTarget, then broadcasts anger before renewing visible adults.
        dont_hunt_for_a_while(m, cx.level.random());
        let Who::Mob(hoglin) = target else { return };
        for &mob in &m.extra.piglin.nearby_adults {
            if cx.w.seen(mob).is_some_and(|s| {
                s.alive
                    && s.species == Species::Piglin
                    && !s.cannot_hunt
                    && recipient_attackable(s, cx.w, target)
            }) {
                cx.events.push(MobEvent::HuntHoglin {
                    mob,
                    target: hoglin,
                });
            }
        }
        for &mob in &m.extra.piglin.adults {
            cx.events.push(MobEvent::PiglinHuntWait { mob });
        }
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        if let crate::mobs::TargetChange::Set(target) = cx.w.change_target(m, true, None) {
            m.ai.target = target;
        }
    }
}
pub fn register_brute(m: &mut Mob) {
    delay_sensors(m);
    let g = &mut m.ai.goals;
    // `PiglinBruteAi` has no `FloatGoal`: a brute sinks in water.
    // `PiglinBruteAi.initFightActivity`: `MeleeAttack.create(20)` plain.
    // Its holding-a-usable-non-melee-weapon test asks
    // `Mob.canUseNonMeleeWeapon`, false on `Mob` and never overridden by
    // `PiglinBrute` (only `Piglin` overrides it), so no weapon test applies
    // to a brute, crossbow in hand or not.
    g.add(2, FightMelee::default());
    // `PiglinBruteAi.createIdleMovementBehaviors`: `InteractWith` visits to a
    // piglin and to a brute ahead of `StrollToPoi(HOME, 0.6, 2, 100)`, so a brute
    // that drifts off walks back to the spot `initMemories` remembered for it.
    g.add(5, BruteVisit::new(Species::Piglin));
    g.add(5, BruteVisit::new(Species::PiglinBrute));
    g.add(5, BruteStrollHome { next_ok: 0 });
    g.add(5, Stroll::avoiding_water(0.6));
    g.add(6, LookAtPlayer::new(8.0));
    // No `alert()`: `PiglinBruteAi.wasHurtBy` (`maybeRetaliate`, in
    // `before_goals`) calls the piglins and brutes of `NEARBY_ADULT_PIGLINS`
    // itself; a species-only alert here would duplicate that for brutes
    // and miss the piglins. The goal still takes the attacker as target.
    let mut hurt = HurtByTarget::new();
    hurt.ignore = vec![Species::Piglin, Species::PiglinBrute];
    m.ai.targets.add(1, hurt);
    // `PiglinBruteAi.findNearestValidAttackTarget`, in its order: the
    // `ANGRY_AT` mob or player, then the nearest visible attackable player,
    // then a nemesis (a wither skeleton or the wither).
    m.ai.targets.add(2, AngryTarget::new(brute_angry_branch));
    m.ai.targets
        .add(3, NearestTarget::player(true).when(brute_player_gate));
    m.ai.targets.add(
        4,
        NearestTarget::species(&[Species::WitherSkeleton, Species::Wither], true)
            .when(brute_nemesis_gate),
    );
}
/// `PiglinBruteAi.HOME_CLOSE_ENOUGH_DISTANCE`: how near home the walk target
/// counts as arrived.
pub(super) const HOME_CLOSE_ENOUGH: i32 = 2;
/// `PiglinBruteAi.HOME_TOO_FAR_DISTANCE`: past this the memory is no help.
pub(super) const HOME_TOO_FAR: f64 = 100.0;
/// One candidate of the idle movement `RunOne`.
#[derive(Clone, Debug)]
pub(super) enum IdleKid {
    Stroll(Stroll),
    Walk(WalkToLookTarget),
    /// `DoNothing(30, 60)`: a pause the shuffle can pick like any behaviour.
    Pause,
}

/// The piglin/hoglin idle movement behaviours as one goal: `RunOne` shuffles
/// its candidates by weight (stroll 2, look-target walk 2, do nothing 1)
/// every time the mob is idle and the first that may start runs â€” so the
/// look-walk does not crowd out strolling and pauses the way a fixed goal
/// order ahead of the stroll would.
#[derive(Clone, Debug)]
pub(super) struct IdleMovement {
    pub(super) kids: Vec<(IdleKid, i32, f64)>,
    pub(super) running: Option<usize>,
    pub(super) pause_until: i64,
    pub(super) random: horizon_core::random::LegacyRandom,
}
impl IdleMovement {
    pub(super) fn new(stroll: Stroll, walk: WalkToLookTarget, seed: i64) -> Self {
        Self {
            kids: vec![
                (IdleKid::Stroll(stroll), 2, 0.0),
                (IdleKid::Walk(walk), 2, 0.0),
                (IdleKid::Pause, 1, 0.0),
            ],
            running: None,
            pause_until: 0,
            random: horizon_core::random::LegacyRandom::new(seed),
        }
    }
}
impl Goal for IdleMovement {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        // `ShufflingList.shuffle`: a fresh weight per entry, stable-sorted.
        for k in &mut self.kids {
            let r = self.random.next_float();
            k.2 = -horizon_core::jmath::pow(f64::from(r), f64::from(1.0_f32 / k.1 as f32));
        }
        self.kids.sort_by(|a, b| a.2.total_cmp(&b.2));
        for (i, kid) in self.kids.iter_mut().enumerate() {
            let ok = match &mut kid.0 {
                IdleKid::Stroll(s) => s.can_use(m, cx),
                IdleKid::Walk(w) => w.can_use(m, cx),
                IdleKid::Pause => true,
            };
            if ok {
                self.running = Some(i);
                return true;
            }
        }
        false
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        match self.running.and_then(|i| self.kids.get_mut(i)) {
            Some((IdleKid::Stroll(s), _, _)) => s.can_continue(m, cx),
            Some((IdleKid::Walk(w), _, _)) => w.can_continue(m, cx),
            Some((IdleKid::Pause, _, _)) => i64::from(m.age) < self.pause_until,
            None => false,
        }
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        match self.running.and_then(|i| self.kids.get_mut(i)) {
            Some((IdleKid::Stroll(s), _, _)) => s.start(m, cx),
            Some((IdleKid::Walk(w), _, _)) => w.start(m, cx),
            Some((IdleKid::Pause, _, _)) => {
                self.pause_until = i64::from(m.age)
                    + 30
                    + i64::from(cx.level.random().next_int_bound(31).unwrap_or(0));
            }
            None => {}
        }
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        match self.running.and_then(|i| self.kids.get_mut(i)) {
            Some((IdleKid::Stroll(s), _, _)) => s.tick(m, cx),
            Some((IdleKid::Walk(w), _, _)) => w.tick(m, cx),
            _ => {}
        }
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        match self.running.and_then(|i| self.kids.get_mut(i)) {
            Some((IdleKid::Stroll(s), _, _)) => s.stop(m, cx),
            Some((IdleKid::Walk(w), _, _)) => w.stop(m, cx),
            _ => {}
        }
        self.running = None;
    }
}

/// `SetWalkTargetFromLookTarget.create(speed, 3)` of the piglin and hoglin
/// idle movement behaviours: walk toward the nearest visible entity within
/// 8 blocks (the look target `SetEntityLookTarget` / `...Sometimes` picks),
/// unless already within 3 of it. The piglin form is gated on not seeing a
/// player holding a loved item; the hoglin form is not.
#[derive(Clone, Debug)]
pub(super) struct WalkToLookTarget {
    pub(super) speed: f64,
    pub(super) loved_gate: bool,
    pub(super) target: Option<Who>,
    /// The block the current walk targets (the look target's, refreshed in
    /// `tick` when it moves more than 2 blocks, as `MoveToTargetSink` does).
    pub(super) target_block: Option<[i32; 3]>,
    /// `CANT_REACH_WALK_TARGET_SINCE` back-off: the game time before which a
    /// failed path search is not retried (by a random 0..39 ticks).
    pub(super) next_ok: i64,
}
impl WalkToLookTarget {
    pub(super) fn new(speed: f64, loved_gate: bool) -> Self {
        Self {
            speed,
            loved_gate,
            target: None,
            target_block: None,
            next_ok: 0,
        }
    }
    pub(super) fn block_of(at: Vec3) -> [i32; 3] {
        [
            at.x.floor() as i32,
            at.y.floor() as i32,
            at.z.floor() as i32,
        ]
    }
    pub(super) fn manhattan(a: [i32; 3], b: [i32; 3]) -> i32 {
        (a[0] - b[0]).abs() + (a[1] - b[1]).abs() + (a[2] - b[2]).abs()
    }
    pub(super) fn at(who: Who, cx: &Cx) -> Option<Vec3> {
        match who {
            Who::Player => cx.w.selected_player().map(|p| p.position),
            Who::Mob(id) => cx.w.seen(id).map(|s| s.position),
        }
    }
}
impl Goal for WalkToLookTarget {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let (idle, sees_loved) = {
            let b = &m.extra.piglin;
            (b.activity == Activity::Idle, b.sees_loved)
        };
        if !idle || (self.loved_gate && sees_loved) {
            self.target = None;
            return false;
        }
        if cx.w.game_time < self.next_ok {
            return false;
        }
        // `living_near` is nearest-first, as the look behaviour's search is:
        // the nearest visible entity within 8 blocks is the look target, and
        // the close-enough gate below applies to it alone.
        let mut nearest = None;
        for who in living_near(m, cx.w) {
            let at = match who {
                Who::Player => cx.w.selected_player().map(|p| p.position),
                Who::Mob(id) => cx.w.seen(id).map(|s| s.position),
            };
            let Some(at) = at else { continue };
            if m.distance_sqr(at) > 8.0 * 8.0 {
                continue;
            }
            if visible(m, cx.w, who) {
                nearest = Some((who, at));
                break;
            }
        }
        let Some((who, at)) = nearest else {
            self.target = None;
            return false;
        };
        if m.distance_sqr(at) <= 3.0 * 3.0 {
            self.target = None;
            return false;
        }
        let block = Self::block_of(at);
        // Within the path's arrival tolerance (block-Manhattan) the path
        // would be just the current node: refuse it up front.
        if Self::manhattan(Self::block_of(m.position), block) <= 3 {
            self.target = None;
            return false;
        }
        m.ai.pending_path = m.create_path_to(cx.w, block, 3);
        match &m.ai.pending_path {
            Some(path) if path.nodes.len() > 1 => {
                self.target = Some(who);
                self.target_block = Some(block);
                true
            }
            // No path, or only the starting node: back off a random 0..39
            // ticks instead of re-searching every selector tick.
            _ => {
                self.next_ok =
                    cx.w.game_time + i64::from(cx.level.random().next_int_bound(40).unwrap_or(0));
                m.ai.pending_path = None;
                false
            }
        }
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        // `MoveToTargetSink.reachedTarget`: Manhattan blocks to the walk
        // target, with no cap on how far the target may meanwhile be.
        !m.ai.nav.is_done()
            && self.target_block.is_some_and(|pos| {
                !crate::mobs::brain::WalkTarget::new(pos, self.speed, 3).reached(m)
            })
            && self.target.is_some_and(|who| Self::at(who, cx).is_some())
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        let path = m.ai.pending_path.take();
        m.nav_move_to_path(cx.w, path, self.speed);
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        // `MoveToTargetSink` re-paths when the target moved more than 2
        // blocks from the walk target it is following.
        let Some(who) = self.target else { return };
        let Some(at) = Self::at(who, cx) else {
            return;
        };
        let block = Self::block_of(at);
        if self
            .target_block
            .is_some_and(|from| Self::manhattan(from, block) > 2)
            && let Some(path) = m.create_path_to(cx.w, block, 3)
        {
            m.nav_move_to_path(cx.w, Some(path), self.speed);
            self.target_block = Some(block);
        }
    }
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        self.target = None;
        self.target_block = None;
        m.nav_stop();
    }
}

/// `InteractWith.of(type, 8, INTERACTION_TARGET, 0.6, 2)` of
/// `PiglinBruteAi.createIdleMovementBehaviors`: the brute walks over to the
/// nearest visible mob of the given kind within 8 blocks, at speed 0.6, and
/// counts itself arrived within 2 blocks of it. (Vanilla also remembers the
/// target in `INTERACTION_TARGET` for the look behaviour; stopping at
/// arrival is the movement this goal drives.)
#[derive(Clone, Debug)]
pub(super) struct BruteVisit {
    pub(super) species: Species,
    pub(super) target: Option<u32>,
}
impl BruteVisit {
    pub(super) fn new(species: Species) -> Self {
        Self {
            species,
            target: None,
        }
    }
}
impl Goal for BruteVisit {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        // `living_near` is nearest-first, as the behaviour's search is: the
        // nearest visible mob of the kind within 8 blocks is the target, and
        // the arrival gates below apply to it alone.
        let mut nearest = None;
        for who in living_near(m, cx.w) {
            let Who::Mob(id) = who else { continue };
            let Some(seen) = cx.w.seen(id) else { continue };
            if seen.species != self.species || m.distance_sqr(seen.position) > 8.0 * 8.0 {
                continue;
            }
            if visible(m, cx.w, who) {
                nearest = Some((id, seen.position));
                break;
            }
        }
        let Some((id, at)) = nearest else {
            self.target = None;
            return false;
        };
        let block = [
            at.x.floor() as i32,
            at.y.floor() as i32,
            at.z.floor() as i32,
        ];
        // Already within 2 blocks, or within the path's arrival tolerance
        // (block-Manhattan, as the pathfinder measures it): starting would
        // accept a one-node path that goes nowhere and restart every tick.
        let from = [
            m.position.x.floor() as i32,
            m.position.y.floor() as i32,
            m.position.z.floor() as i32,
        ];
        let manhattan =
            (block[0] - from[0]).abs() + (block[1] - from[1]).abs() + (block[2] - from[2]).abs();
        if m.distance_sqr(at) <= 2.0 * 2.0 || manhattan <= HOME_CLOSE_ENOUGH {
            self.target = None;
            return false;
        }
        m.ai.pending_path = m.create_path_to(cx.w, block, HOME_CLOSE_ENOUGH);
        if m.ai.pending_path.is_none() {
            return false;
        }
        self.target = Some(id);
        true
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        !m.ai.nav.is_done()
            && self.target.is_some_and(|id| {
                cx.w.seen(id)
                    .is_some_and(|s| m.distance_sqr(s.position) > 2.0 * 2.0)
            })
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        let path = m.ai.pending_path.take();
        m.nav_move_to_path(cx.w, path, 0.6);
    }
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        m.nav_stop();
    }
}

/// `StrollToPoi(HOME, 0.6F, 2, 100)` of `PiglinBruteAi.createIdleMovementBehaviors`:
/// a brute more than a hundred blocks from the spot it was spawned at gives up
/// on it, and one that has wandered off walks back to within two blocks of it.
///
/// The vanilla behaviour sets the walk target home every 80 ticks; this goal
/// instead keeps it only while the brute is outside the reach of the plain
/// stroll that shares its priority (`RandomStroll`, ten blocks), which is the
/// wandering `StrollAroundPoi(HOME, 0.6F, 5)` of the same activity does around
/// the memory. A goal selector here starts the first goal that may run, where
/// vanilla draws a weighted one each time, so a home target that outranked the
/// stroll inside its own reach would leave the brute standing at home. As in
/// vanilla, a try is followed by 80 ticks without one (`nextOkStartTime`), so a
/// home it cannot path to costs one search every four seconds, not every tick.
#[derive(Clone, Debug)]
pub(super) struct BruteStrollHome {
    /// `StrollToPoi.nextOkStartTime`: the game time before which it does not try.
    pub(super) next_ok: i64,
}
impl Goal for BruteStrollHome {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let Some(home) = m.extra.home else {
            return false;
        };
        // Vec3.atBottomCenterOf, the point `closerToCenterThan` measures from.
        let center = Vec3::new(
            f64::from(home[0]) + 0.5,
            f64::from(home[1]),
            f64::from(home[2]) + 0.5,
        );
        let distance = m.distance_sqr(center);
        if distance >= HOME_TOO_FAR * HOME_TOO_FAR
            || distance <= 10.0 * 10.0
            || cx.w.game_time < self.next_ok
        {
            return false;
        }
        self.next_ok = cx.w.game_time + 80;
        m.ai.pending_path = m.create_path_to(cx.w, home, HOME_CLOSE_ENOUGH);
        m.ai.pending_path.is_some()
    }
    fn can_continue(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        !m.ai.nav.is_done()
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        let path = m.ai.pending_path.take();
        m.nav_move_to_path(cx.w, path, 0.6);
    }
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        m.nav_stop();
    }
}
/// `AdultSensor` and `HoglinAi.initIdleActivity`'s
/// `BabyFollowAdult.create(ADULT_FOLLOW_RANGE, 0.6F)`: a baby with no walk
/// target follows the nearest adult hoglin in sight that is 5 to 17 blocks
/// away, at 0.6, until it is within 4.
#[derive(Clone, Debug, Default)]
pub(super) struct BabyFollowAdult {
    pub(super) adult: Option<u32>,
    /// The block the current walk targets (the adult's, refreshed in `tick`
    /// when it moves more than 2 blocks, as `MoveToTargetSink` does).
    pub(super) target_block: Option<[i32; 3]>,
}
/// `HoglinAi.ADULT_FOLLOW_RANGE = UniformInt.of(5, 16)` and
/// `SPEED_MULTIPLIER_WHEN_FOLLOWING_ADULT`.
pub(super) const ADULT_FOLLOW_MIN: f64 = 5.0;
pub(super) const ADULT_FOLLOW_MAX: f64 = 16.0;
pub(super) const ADULT_FOLLOW_SPEED: f64 = 0.6;
/// `closerThan(adult, maxInclusive + 1) && !closerThan(adult, minInclusive)`.
pub(super) fn in_adult_follow_range(d_sqr: f64) -> bool {
    (ADULT_FOLLOW_MIN * ADULT_FOLLOW_MIN..(ADULT_FOLLOW_MAX + 1.0) * (ADULT_FOLLOW_MAX + 1.0))
        .contains(&d_sqr)
}
impl BabyFollowAdult {
    /// `NEAREST_VISIBLE_ADULT` (`AdultSensor`): the first of the visible adult
    /// hoglins `hoglin_sense` stored (`NEAREST_VISIBLE_ADULT_HOGLINS`), which
    /// are nearest first.
    pub(super) fn nearest_adult(m: &Mob) -> Option<u32> {
        m.extra.piglin.adults.first().copied()
    }
    pub(super) fn target(&self, m: &Mob, cx: &Cx) -> Option<([f64; 3], f64)> {
        let s = cx.w.seen(self.adult?)?;
        Some((
            [s.position.x, s.position.y, s.position.z],
            m.distance_sqr(s.position),
        ))
    }
}
impl Goal for BabyFollowAdult {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | LOOK
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if !m.is_baby() || m.extra.piglin.activity != Activity::Idle || !m.ai.nav.is_done() {
            return false;
        }
        self.adult = Self::nearest_adult(m);
        self.target(m, cx)
            .is_some_and(|(_, d)| in_adult_follow_range(d))
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        m.is_baby()
            && m.extra.piglin.activity == Activity::Idle
            && !m.ai.nav.is_done()
            && self
                .target(m, cx)
                .is_some_and(|(_, d)| d > (ADULT_FOLLOW_MIN - 1.0) * (ADULT_FOLLOW_MIN - 1.0))
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        if let Some((at, _)) = self.target(m, cx) {
            m.nav_move_to_entity(cx.w, at, ADULT_FOLLOW_MIN as i32 - 1, ADULT_FOLLOW_SPEED);
            self.target_block = Some(WalkToLookTarget::block_of(Vec3::new(at[0], at[1], at[2])));
        }
    }
    fn stop(&mut self, m: &mut Mob, _cx: &mut Cx) {
        m.nav_stop();
        self.adult = None;
        self.target_block = None;
    }
    fn every_tick(&self) -> bool {
        true
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let Some(s) = self.adult.and_then(|a| cx.w.seen(a)) else {
            return;
        };
        let at = [s.position.x, s.position.y, s.position.z];
        m.look_at([at[0], s.eye_y, at[2]]);
        let block = WalkToLookTarget::block_of(s.position);
        // `MoveToTargetSink` re-paths when the walk target moved more than
        // 2 blocks (squared block distance > 4) from the one last followed.
        if self.target_block.is_some_and(|from| {
            from.into_iter()
                .zip(block)
                .map(|(a, b)| (f64::from(a) - f64::from(b)).powi(2))
                .sum::<f64>()
                > 4.0
        }) && m.nav_move_to_entity(cx.w, at, ADULT_FOLLOW_MIN as i32 - 1, ADULT_FOLLOW_SPEED)
        {
            self.target_block = Some(block);
        }
    }
}

pub fn register_hoglin(m: &mut Mob) {
    delay_sensors(m);
    let g = &mut m.ai.goals;
    // `HoglinAi.initCoreActivity` has only the look and move sinks: no `FloatGoal`.
    // `HoglinAi.initRetreatActivity`: `SetWalkTargetAwayFrom.entity(AVOID_TARGET, 1.3, 15, false)`.
    g.add(1, WalkAway::retreat(1.3, 15.0, false));
    // HoglinAi: MeleeAttack.create(40) for adults, 15 for babies, in the
    // fight activity. Its `ATTACK_COOLING_DOWN` lives 40 brain ticks and
    // `MemorySlot.tick` erases it on the 41st, so hits come 41 (16) apart.
    g.add(2, InFight(melee_attack_by_age(40, 15)));
    g.add(3, NotRetreating(crate::mobs::goals::Breed::new(1.0)));
    g.add(3, HoglinAvoidRepellent);
    // `HoglinAi.initIdleActivity`: an adult keeps away from the nearest adult
    // piglin it sees, `SetWalkTargetAwayFrom.entity(NEAREST_VISIBLE_ADULT_PIGLIN, 0.4, 8, false)`.
    g.add(3, WalkAway::adult_piglin(0.4, 8.0, false));
    // `HoglinAi.initIdleActivity`: `BabyFollowAdult.create(ADULT_FOLLOW_RANGE, 0.6F)`.
    g.add(4, BabyFollowAdult::default());
    // `HoglinAi.createIdleMovementBehaviors` is one weighted `RunOne`
    // (stroll 2 / look-target walk 2 / do nothing 1): `IdleMovement`.
    g.add(
        5,
        IdleMovement::new(
            Stroll::avoiding_water(0.4),
            WalkToLookTarget::new(0.4, false),
            i64::from(m.id),
        ),
    );
    g.add(6, LookAtPlayer::new(8.0));
    // The retaliation's broadcast is `hoglin_hurt`'s (`HoglinAi.broadcastAttackTarget`), not an alert.
    m.ai.targets.add(1, HurtByTarget::new());
    // `HoglinAi.findNearestValidAttackTarget`: nothing while pacified or
    // breeding, and `StartAttacking` is not in the retreat activity.
    m.ai.targets.add(
        2,
        NearestTarget::player(true).when(|m, _| hoglin_seeks_player(m)),
    );
}
pub fn register_zoglin(m: &mut Mob) {
    let g = &mut m.ai.goals;
    // `Zoglin` registers no `FloatGoal` either: it sinks in water.
    // `Zoglin.initFightActivity`: `create(40)` for adults, 15 for babies.
    g.add(2, melee_attack_by_age(40, 15));
    g.add(5, Stroll::avoiding_water(0.4));
    g.add(6, LookAtPlayer::new(8.0));
    m.ai.targets.add(1, HurtByTarget::new());
    m.ai.targets.add(2, NearestTarget::player(true));
    // Zoglin.isTargetable: anything but creepers and other zoglins.
    m.ai.targets.add(
        3,
        NearestTarget::new(
            Prey::Filter(|s| !matches!(s.species, Species::Creeper | Species::Zoglin)),
            true,
        )
        .interval(10),
    );
}
/// `SetWalkTargetAwayFrom.pos(NEAREST_REPELLENT, 1.0, 8, true)` of the hoglin's
/// idle activity: closer than 8 blocks to a repellent, walk away from it.
#[derive(Clone, Debug)]
pub(super) struct HoglinAvoidRepellent;
impl Goal for HoglinAvoidRepellent {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let Some(r) = m.extra.repellent else {
            return false;
        };
        // The idle activity's behaviour: not in the retreat.
        if m.extra.piglin.activity == Activity::Avoid {
            return false;
        }
        // Vec3.atBottomCenterOf.
        let avoid = [
            f64::from(r[0]) + 0.5,
            f64::from(r[1]),
            f64::from(r[2]) + 0.5,
        ];
        if m.distance_sqr(Vec3::new(avoid[0], avoid[1], avoid[2])) >= 64.0 {
            return false;
        }
        for _ in 0..10 {
            if let Some(p) = m.land_random_pos_away(cx.w, 16, 7, avoid) {
                let at = [
                    p[0].floor() as i32,
                    p[1].floor() as i32,
                    p[2].floor() as i32,
                ];
                m.ai.pending_path = m.create_path_to(cx.w, at, 0);
                return m.ai.pending_path.is_some();
            }
        }
        false
    }
    fn can_continue(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        !m.ai.nav.is_done()
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        let path = m.ai.pending_path.take();
        m.nav_move_to_path(cx.w, path, 1.0);
    }
}
/// `PiglinAi.avoidRepellent`: `SetWalkTargetAwayFrom.pos(NEAREST_REPELLENT, 1.0, 8, false)`
/// of the idle activity. Closer than 8 blocks to a repellent and not walking
/// anywhere, walk away from it.
#[derive(Clone, Debug)]
pub(super) struct PiglinAvoidRepellent;
impl Goal for PiglinAvoidRepellent {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let Some(r) = m.extra.repellent else {
            return false;
        };
        // The idle and celebrate activities: not fighting, admiring or
        // retreating, and no walk target yet.
        if m.ai.target.is_some()
            || m.extra.using_item > 0
            || m.extra.piglin.activity == Activity::Avoid
            || !m.ai.nav.is_done()
        {
            return false;
        }
        // Vec3.atBottomCenterOf.
        let avoid = [
            f64::from(r[0]) + 0.5,
            f64::from(r[1]),
            f64::from(r[2]) + 0.5,
        ];
        if m.distance_sqr(Vec3::new(avoid[0], avoid[1], avoid[2])) >= 64.0 {
            return false;
        }
        for _ in 0..10 {
            if let Some(p) = m.land_random_pos_away(cx.w, 16, 7, avoid) {
                let at = [
                    p[0].floor() as i32,
                    p[1].floor() as i32,
                    p[2].floor() as i32,
                ];
                m.ai.pending_path = m.create_path_to(cx.w, at, 0);
                return m.ai.pending_path.is_some();
            }
        }
        false
    }
    fn can_continue(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        !m.ai.nav.is_done()
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        let path = m.ai.pending_path.take();
        m.nav_move_to_path(cx.w, path, 1.0);
    }
}
/// `PiglinAi.isPlayerHoldingLovedItem`: the idle and celebrate activities'
/// `SetEntityLookTarget.create(.., 14.0)` and the ride activity's, with 8.0,
/// turn to look at the player in sight within that many blocks who holds gold.
#[derive(Clone, Debug)]
pub(super) struct LookAtLoved;
impl LookAtLoved {
    /// The eye of the player to watch, if there is one.
    pub(super) fn watched(m: &mut Mob, cx: &mut Cx) -> Option<[f64; 3]> {
        let range_sqr = match m.extra.piglin.activity {
            Activity::Idle | Activity::Celebrate => 196.0,
            Activity::Ride => 64.0,
            _ => return None,
        };
        let p = cx.w.selected_player()?;
        if !holds_loved(cx.w, p) || m.distance_sqr(p.position) > range_sqr {
            return None;
        }
        let eye = p.eye;
        let range = m.attrs.follow_range;
        m.can_see_player(cx.w, range).then_some(eye)
    }
}
impl Goal for LookAtLoved {
    goal_clone!();
    fn flags(&self) -> u8 {
        LOOK
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        Self::watched(m, cx).is_some()
    }
    fn every_tick(&self) -> bool {
        true
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        if let Some(eye) = Self::watched(m, cx) {
            m.look_at(eye);
        }
    }
}
/// Admiring a gold item held in the off hand: stand and look at it.
#[derive(Clone, Debug)]
pub(super) struct Admire;
/// `initAdmireItemActivity` for an item only seen: the idle and fight behaviours
/// stand by while `GoToWantedItem` (the game sets the point) walks to it.
#[derive(Clone, Debug)]
pub(super) struct AdmireSeen;
impl Goal for AdmireSeen {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | LOOK
    }
    fn can_use(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        m.extra.piglin.seen_admire > 0 && m.extra.off_hand_id().is_none()
    }
    fn every_tick(&self) -> bool {
        true
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        if let Some(p) = m.extra.point
            && m.ai.nav.is_done()
        {
            m.nav_move_to(cx.w, p, 1.0);
        }
    }
}
impl Goal for Admire {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | LOOK
    }
    fn can_use(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        m.extra.using_item > 0 && m.extra.off_hand_id().is_some()
    }
    fn start(&mut self, m: &mut Mob, _: &mut Cx) {
        m.nav_stop();
    }
}
/// The celebrate activity: `GoToTargetLocation` on the spot a killed target
/// fell (within 2 blocks, or 4 and slower while dancing).
#[derive(Clone, Debug)]
pub(super) struct Celebrate;
impl Celebrate {
    pub(super) fn walk(m: &mut Mob, cx: &mut Cx) {
        let Some(at) = m.extra.home else { return };
        let (close, speed) = if m.extra.scratch[0] > 0 {
            (4.0, 0.6)
        } else {
            (2.0, 1.0)
        };
        let center = Vec3::new(
            f64::from(at[0]) + 0.5,
            f64::from(at[1]),
            f64::from(at[2]) + 0.5,
        );
        if m.distance_sqr(center) >= close * close {
            m.nav_move_to(cx.w, [center.x, center.y, center.z], speed);
        }
    }
}
impl Goal for Celebrate {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE
    }
    fn can_use(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        m.extra.scratch[1] > 0 && m.extra.home.is_some() && m.extra.using_item == 0
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        Self::walk(m, cx);
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        if m.ai.nav.is_done() {
            Self::walk(m, cx);
        }
    }
}
/// `GoToWantedItem`: walk to the gold the game spotted.
#[derive(Clone, Debug)]
pub(super) struct GoToWantedItem;
impl Goal for GoToWantedItem {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let Some(p) = m.extra.point else {
            return false;
        };
        m.extra.using_item == 0 && m.nav_move_to(cx.w, p, 1.0)
    }
    fn can_continue(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        m.extra.point.is_some() && !m.ai.nav.is_done()
    }
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        m.extra.point = None;
    }
}

use super::*;

/// What kind of mob `who` is: none for the player.
pub(super) fn species_of(w: &MobWorld, who: Who) -> Option<Species> {
    match who {
        Who::Player => None,
        Who::Mob(id) => w.seen(id).map(|s| s.species),
    }
}
/// What `SetWalkTargetAwayFrom.entity` walks away from.
#[derive(Clone, Copy, Debug)]
pub(super) enum AwayFrom {
    /// The retreat activity's `AVOID_TARGET`.
    AvoidTarget,
    /// The idle activity's `NEAREST_VISIBLE_ADULT_PIGLIN` (a hoglin's).
    AdultPiglin,
}
/// `SetWalkTargetAwayFrom.entity(memory, speed, desiredDistance, interruptCurrentWalk)`:
/// closer than the desired distance to what it avoids, pick a spot away
/// from it and walk there, unless a walk is on and may not be interrupted.
/// A walk at the same speed whose spot lies away from it is left alone.
#[derive(Clone, Debug)]
pub(super) struct WalkAway {
    pub(super) from: AwayFrom,
    pub(super) speed: f64,
    pub(super) desired: f64,
    pub(super) interrupt: bool,
}
impl WalkAway {
    pub(super) fn retreat(speed: f64, desired: f64, interrupt: bool) -> Self {
        Self {
            from: AwayFrom::AvoidTarget,
            speed,
            desired,
            interrupt,
        }
    }
    pub(super) fn adult_piglin(speed: f64, desired: f64, interrupt: bool) -> Self {
        Self {
            from: AwayFrom::AdultPiglin,
            speed,
            desired,
            interrupt,
        }
    }
    /// Where the avoided entity stands, while the activity this behaviour
    /// belongs to is the active one.
    pub(super) fn source(&self, m: &Mob, w: &MobWorld) -> Option<Vec3> {
        let b = &m.extra.piglin;
        match self.from {
            AwayFrom::AvoidTarget if b.activity == Activity::Avoid => b.avoid.map(|a| a.at),
            AwayFrom::AdultPiglin if b.activity == Activity::Idle && !m.is_baby() => b
                .nearest_piglin
                .and_then(|id| w.seen(id))
                .map(|s| s.position),
            _ => None,
        }
    }
    /// One run of the behaviour: whether it sets a new walk target, which
    /// it leaves as the path in `pending_path`.
    pub(super) fn step(&self, m: &mut Mob, cx: &mut Cx) -> bool {
        let Some(from) = self.source(m, cx.w) else {
            return false;
        };
        let walking = !m.ai.nav.is_done();
        if walking && !self.interrupt {
            return false;
        }
        if m.distance_sqr(from) >= self.desired * self.desired {
            return false;
        }
        if walking
            && m.ai.nav.speed_modifier == self.speed
            && let Some(end) = m.ai.nav.path.as_ref().and_then(|p| p.end())
        {
            let (cx0, cy0, cz0) = (
                f64::from(end.x) + 0.5 - m.position.x,
                f64::from(end.y) - m.position.y,
                f64::from(end.z) + 0.5 - m.position.z,
            );
            let (ax, ay, az) = (
                from.x - m.position.x,
                from.y - m.position.y,
                from.z - m.position.z,
            );
            if cx0 * ax + cy0 * ay + cz0 * az < 0.0 {
                return false;
            }
        }
        let away = [from.x, from.y, from.z];
        for _ in 0..10 {
            if let Some(p) = m.land_random_pos_away(cx.w, 16, 7, away) {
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
}
impl Goal for WalkAway {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.step(m, cx)
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.source(m, cx.w).is_some() && !m.ai.nav.is_done()
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        let path = m.ai.pending_path.take();
        m.nav_move_to_path(cx.w, path, self.speed);
    }
    fn every_tick(&self) -> bool {
        true
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        if self.step(m, cx) {
            let path = m.ai.pending_path.take();
            m.nav_move_to_path(cx.w, path, self.speed);
        }
    }
}
/// A goal of the idle and fight activities: it waits while the brain is in
/// the retreat activity.
#[derive(Clone, Debug)]
pub(super) struct NotRetreating<G>(pub(super) G);
impl<G: Goal + Clone + 'static> Goal for NotRetreating<G> {
    goal_clone!();
    fn flags(&self) -> u8 {
        self.0.flags()
    }
    fn name(&self) -> &'static str {
        self.0.name()
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        m.extra.piglin.activity != Activity::Avoid && self.0.can_use(m, cx)
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        m.extra.piglin.activity != Activity::Avoid && self.0.can_continue(m, cx)
    }
    fn interruptable(&self) -> bool {
        self.0.interruptable()
    }
    fn every_tick(&self) -> bool {
        self.0.every_tick()
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.start(m, cx)
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.stop(m, cx)
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.tick(m, cx)
    }
}

/// A goal of the fight activity: `HoglinAi.updateActivity` runs after the
/// brain, so a hoglin given a target fights from the next tick on (here
/// `brain_step` runs after the goals). The goal may start a tick early, as
/// the goal selector picks new goals every other tick only and the brain
/// every tick, but it acts only once the activity is fight.
#[derive(Clone, Debug)]
pub(super) struct InFight<G>(pub(super) G);
impl<G: Goal + Clone + 'static> Goal for InFight<G> {
    goal_clone!();
    fn flags(&self) -> u8 {
        self.0.flags()
    }
    fn name(&self) -> &'static str {
        self.0.name()
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.0.can_use(m, cx)
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.0.can_continue(m, cx)
    }
    fn interruptable(&self) -> bool {
        self.0.interruptable()
    }
    fn every_tick(&self) -> bool {
        self.0.every_tick()
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.start(m, cx)
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.stop(m, cx)
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        if m.extra.piglin.activity == Activity::Fight {
            self.0.tick(m, cx)
        }
    }
}

/// A goal of the idle and avoid activities' movement: the ride activity has
/// none of it (`PiglinAi.initRideHoglinActivity`), so it waits while the
/// brain is in the ride activity.
#[derive(Clone, Debug)]
pub(super) struct NotRiding<G>(pub(super) G);
impl<G: Goal + Clone + 'static> Goal for NotRiding<G> {
    goal_clone!();
    fn flags(&self) -> u8 {
        self.0.flags()
    }
    fn name(&self) -> &'static str {
        self.0.name()
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        m.extra.piglin.activity != Activity::Ride && self.0.can_use(m, cx)
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        m.extra.piglin.activity != Activity::Ride && self.0.can_continue(m, cx)
    }
    fn interruptable(&self) -> bool {
        self.0.interruptable()
    }
    fn every_tick(&self) -> bool {
        self.0.every_tick()
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.start(m, cx)
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.stop(m, cx)
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.tick(m, cx)
    }
}

/// Whether a player target still stands: `findNearestValidAttackTarget`
/// picks one — `check_target` asks it before dropping the target when the anger
/// or universal anger runs out.
pub(super) fn hostile_to_player(m: &Mob, w: &MobWorld) -> bool {
    // `StartAttacking` is in the idle and celebrate activities, not in the retreat.
    if m.is_baby() || m.extra.piglin.activity == Activity::Avoid {
        return false;
    }
    match m.species() {
        // `findNearestValidAttackTarget`: the `ANGRY_AT` player, then while
        // `UNIVERSAL_ANGER` lasts the nearest visible attackable player, then
        // one not wearing gold.
        Species::Piglin => {
            (m.extra.anger > 0 && m.extra.piglin.angry_at == Some(Who::Player))
                || m.extra.piglin.universal_anger > 0
                || w.selected_player().is_some_and(|p| !p.gold_armor)
        }
        _ => true,
    }
}
/// `Sensing.hasLineOfSight` for the player, in the shape a `when` gate (a
/// shared `&Mob`) can ask: the seen cache `sees` fills, else the same ray.
pub(super) fn sees_player(m: &Mob, w: &MobWorld) -> bool {
    if let Some(v) = m.ai.seen_cache.iter().find(|(k, _)| *k == Who::Player) {
        return v.1;
    }
    if crate::mobs::ravager::blind(m) {
        return false;
    }
    let Some(t) = w.target_info(Who::Player) else {
        return false;
    };
    let eye = Vec3::new(m.position.x, m.eye_y(), m.position.z);
    w.line_of_sight_for(
        Some(m.position.y),
        eye,
        Vec3::new(t.position.x, t.eye_y, t.position.z),
    )
}
/// `Sensor.isEntityAttackableIgnoringLineOfSight` for the player, in the
/// shape a `when` gate (a shared `&Mob`) can ask: alive, not a spectator or
/// creative, not spared, no ally, within the follow range scaled by the
/// player's visibility (`TargetingConditions`: max(range * visibility, 2)),
/// except for the current attack target, which ignores invisibility testing.
pub(super) fn player_attackable_ignoring_los(m: &Mob, w: &MobWorld) -> bool {
    let Some(p) = w.selected_player() else {
        return false;
    };
    if !p.alive
        || p.spectator
        || p.creative
        || p.hidden
        || m.spares_players(w)
        || p.allies.contains(&m.id)
    {
        return false;
    }
    let visibility = if m.ai.target == Some(Who::Player) {
        1.0
    } else {
        w.player_visibility(p, m.id, p.visibility_percent(&m.kind.id))
    };
    let range = (m.attrs.follow_range * visibility).max(2.0);
    m.distance_sqr(p.position) <= range * range
}
/// `PlayerSensor`'s `NEAREST_VISIBLE_ATTACKABLE_PLAYER` for the one player:
/// attackable ignoring line of sight, and in sight.
pub(super) fn player_visible_attackable(m: &Mob, w: &MobWorld) -> bool {
    player_attackable_ignoring_los(m, w) && sees_player(m, w)
}
/// The `ANGRY_AT` player, while the anger lasts and it stays attackable
/// ignoring line of sight: the first branch of both find-target functions.
pub(super) fn angry_player_valid(m: &Mob, w: &MobWorld) -> bool {
    m.extra.anger > 0
        && m.extra.piglin.angry_at == Some(Who::Player)
        && player_attackable_ignoring_los(m, w)
}
/// An `ANGRY_AT` mob, while the anger lasts and it stays attackable ignoring
/// line of sight. While one stands, `findNearestValidAttackTarget` returns
/// it ahead of every player and nemesis branch.
pub(super) fn angry_mob_valid(m: &Mob, w: &MobWorld) -> bool {
    if m.extra.anger <= 0 {
        return false;
    }
    let Some(Who::Mob(id)) = m.extra.piglin.angry_at else {
        return false;
    };
    let Some(s) = w.seen(id) else {
        return false;
    };
    let range = m.attrs.follow_range;
    // The scaled range of `TargetingConditions`, as `reach_sqr` computes it
    // for a mob target — unless the angry mob is also the current attack
    // target, which `isEntityAttackableIgnoringLineOfSight` tests with
    // invisibility testing ignored.
    let reach = if m.ai.target == Some(Who::Mob(id)) {
        range.max(2.0).powi(2)
    } else {
        w.reach_sqr(id, m, range)
    };
    s.alive
        && !s.playing_dead
        && !m.spares_target(w, Who::Mob(id))
        && m.distance_sqr(s.position) <= reach
}
/// `StartAttacking`'s own gates for a piglin, shared by its player and
/// nemesis goals: an adult, not retreating, not next to a zombified piglin
/// (`findNearestValidAttackTarget` is empty while one is within 6 blocks),
/// and no `ANGRY_AT` mob ahead of them.
pub(super) fn piglin_attack_gate(m: &Mob, w: &MobWorld) -> bool {
    !m.is_baby()
        && m.extra.piglin.activity != Activity::Avoid
        && near_zombified(m, w).is_none()
        && !angry_mob_valid(m, w)
}
/// `PiglinAi.findNearestValidAttackTarget`'s branches before the nemesis,
/// in order: the `ANGRY_AT` mob or player (attackable ignoring line of
/// sight), then under `UNIVERSAL_ANGER` the nearest visible attackable
/// player. None while next to a zombified piglin, a baby or retreating:
/// the whole function is empty then.
pub(super) fn piglin_angry_branch(m: &Mob, w: &MobWorld) -> Option<Who> {
    if m.is_baby() || m.extra.piglin.activity == Activity::Avoid || near_zombified(m, w).is_some() {
        return None;
    }
    if angry_mob_valid(m, w) {
        return m.extra.piglin.angry_at;
    }
    if angry_player_valid(m, w) {
        return Some(Who::Player);
    }
    if m.extra.piglin.universal_anger > 0 && player_visible_attackable(m, w) {
        return Some(Who::Player);
    }
    None
}
/// `PiglinBruteAi.findNearestValidAttackTarget`'s first branch: the
/// `ANGRY_AT` mob or player, attackable ignoring line of sight.
pub(super) fn brute_angry_branch(m: &Mob, w: &MobWorld) -> Option<Who> {
    if angry_mob_valid(m, w) {
        return m.extra.piglin.angry_at;
    }
    if angry_player_valid(m, w) {
        return Some(Who::Player);
    }
    None
}
/// The anger branches of both find-target functions, taken ignoring line of
/// sight within the visibility-scaled range, as `StartAttacking` takes the
/// returned entity; a `NearestTarget` player goal would ask for sight and
/// leave an unseen angry target to block every lower branch untaken. The
/// universal-anger player is the branch's visible exception: kept only in
/// sight, like the goal it replaces.
#[derive(Clone, Debug)]
pub(super) struct AngryTarget {
    pub(super) branch: fn(&Mob, &MobWorld) -> Option<Who>,
    pub(super) found: Option<Who>,
    pub(super) st: TargetState,
}
impl AngryTarget {
    pub(super) fn new(branch: fn(&Mob, &MobWorld) -> Option<Who>) -> Self {
        let mut st = TargetState::default();
        st.unseen_memory = 60;
        Self {
            branch,
            found: None,
            st,
        }
    }
}
impl Goal for AngryTarget {
    goal_clone!();
    fn flags(&self) -> u8 {
        TARGET
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        // `NearestTarget`'s interval: the branch is re-asked at the cadence
        // the other target goals use.
        if m.random.next_int_bound(reduced(10)).unwrap_or(1) != 0 {
            return false;
        }
        self.found = (self.branch)(m, cx.w);
        self.found.is_some()
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let angry = match m.ai.target {
            Some(Who::Player) => angry_player_valid(m, cx.w),
            Some(Who::Mob(_)) => angry_mob_valid(m, cx.w),
            None => false,
        };
        target_continue(&mut self.st, !angry, m, cx)
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        m.set_ai_target(cx.w, self.found);
        let mut st = TargetState::default();
        st.unseen_memory = 60;
        self.st = st;
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        m.set_ai_target(cx.w, None);
    }
}
/// The nemesis branch: after the anger branches, before the gold-less player.
/// The suppressions ask whether a higher branch *stands*, not whether its
/// goal's interval roll fires this tick, so a missed roll cannot invert
/// the order.
pub(super) fn piglin_nemesis_gate(m: &Mob, w: &MobWorld) -> bool {
    piglin_attack_gate(m, w)
        && !angry_player_valid(m, w)
        && !(m.extra.piglin.universal_anger > 0 && player_visible_attackable(m, w))
}
/// The last branch: the sensed player not wearing gold, suppressed while a
/// sensed nemesis stands (the nemesis branch is first in vanilla).
pub(super) fn piglin_gold_less_player(m: &Mob, w: &MobWorld) -> bool {
    piglin_attack_gate(m, w)
        && m.extra
            .piglin
            .gold_less_player
            .is_some_and(|uuid| w.selected_player().is_some_and(|p| p.uuid == uuid))
        && !angry_player_valid(m, w)
        && !(m.extra.piglin.universal_anger > 0 && player_visible_attackable(m, w))
        && m.extra.piglin.nemesis.is_none()
}
/// The nemesis branch as a target goal: acquires through
/// [`piglin_nemesis_branch`], so the target it takes is the one
/// `piglin_is_nearest_valid_attack_target` keeps — a plain
/// `NearestTarget` live scan orders from the eyes and could take (and
/// keep re-taking) a nemesis the sensed memory, ordered from the feet,
/// ranks behind another. Sight is required to keep the target, as the
/// `NearestTarget` goal it replaces required it.
#[derive(Clone, Debug)]
pub(super) struct NemesisTarget {
    pub(super) found: Option<Who>,
    pub(super) st: TargetState,
}
impl NemesisTarget {
    pub(super) fn new() -> Self {
        let mut st = TargetState::default();
        st.unseen_memory = 60;
        Self { found: None, st }
    }
}
impl Goal for NemesisTarget {
    goal_clone!();
    fn flags(&self) -> u8 {
        TARGET
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if m.random.next_int_bound(reduced(10)).unwrap_or(1) != 0 {
            return false;
        }
        if !piglin_nemesis_gate(m, cx.w) {
            return false;
        }
        self.found = piglin_nemesis_branch(m, cx.w);
        self.found.is_some()
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        target_continue(&mut self.st, true, m, cx)
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        m.set_ai_target(cx.w, self.found);
        let mut st = TargetState::default();
        st.unseen_memory = 60;
        self.st = st;
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        m.set_ai_target(cx.w, None);
    }
}
/// The live scan shared by piglins and brutes, which [`piglin_nemesis_branch`] falls
/// back to when no sensed nemesis stands: the nearest wither skeleton or
/// wither in reach and in sight, targetable and not allied, ordered from
/// the eyes. `piglin_sense`'s `NEAREST_VISIBLE_NEMESIS` memory is the
/// sensed form of the same list; the scan covers a nemesis that appears
/// between sensor ticks.
pub(super) fn nearest_visible_nemesis(m: &mut Mob, w: &MobWorld) -> Option<Who> {
    let range = m.attrs.follow_range;
    let pos = Vec3::new(m.position.x, m.eye_y(), m.position.z);
    let id = m.id;
    let teams = &w.teams;
    let own = teams.of(Who::Mob(id));
    w.nearby_species(
        pos,
        range,
        &[Species::WitherSkeleton, Species::Wither],
        move |s| {
            s.id != id
                && matches!(s.species, Species::WitherSkeleton | Species::Wither)
                && s.targetable
                && !s.playing_dead
                && (own.is_none()
                    || !crate::scoreboard::teams_allied(own, teams.of(Who::Mob(s.id))))
        },
    )
    .find(|s| {
        m.distance_sqr(s.position) <= w.reach_sqr(s.id, m, range) && m.sees(w, Who::Mob(s.id))
    })
    .map(|s| Who::Mob(s.id))
}
/// `findNearestValidAttackTarget`'s nemesis branch, shared by the finder
/// and the nemesis target goal so acquisition and the held-target check
/// cannot disagree: the sensed `NEAREST_VISIBLE_NEMESIS` while it still
/// stands, else the live scan. The sensor orders by distance from the
/// feet while the goal's live scan orders from the eyes, so on uneven
/// ground they can name different nemeses; preferring the sensed one in
/// both keeps the acquired target the one the check keeps.
pub(super) fn piglin_nemesis_branch(m: &mut Mob, w: &MobWorld) -> Option<Who> {
    if let Some(nemesis @ Who::Mob(id)) = m.extra.piglin.nemesis
        && w.seen(id)
            .is_some_and(|s| s.alive && s.targetable && !s.playing_dead)
    {
        return Some(nemesis);
    }
    nearest_visible_nemesis(m, w)
}
/// `PiglinAi.findNearestValidAttackTarget`, whole and in its order: empty
/// while a zombified piglin is near, else the `ANGRY_AT` entity attackable
/// ignoring line of sight, else under `UNIVERSAL_ANGER` the nearest visible
/// attackable player, else the sensed `NEAREST_VISIBLE_NEMESIS`, else the
/// sensed player not wearing gold while it stays attackable.
pub(super) fn piglin_find_nearest_valid_attack_target(m: &mut Mob, w: &MobWorld) -> Option<Who> {
    if near_zombified(m, w).is_some() {
        return None;
    }
    if angry_mob_valid(m, w) {
        return m.extra.piglin.angry_at;
    }
    if angry_player_valid(m, w) {
        return Some(Who::Player);
    }
    if m.extra.piglin.universal_anger > 0 && player_visible_attackable(m, w) {
        return Some(Who::Player);
    }
    // `NEAREST_VISIBLE_NEMESIS`: sensed first, else the live scan — the
    // same branch the nemesis goal acquires with.
    if let Some(nemesis) = piglin_nemesis_branch(m, w) {
        return Some(nemesis);
    }
    // `NEAREST_TARGETABLE_PLAYER_NOT_WEARING_GOLD`, rechecked as
    // `Sensor.isEntityAttackable` (sight included) rechecks it in vanilla.
    if m.extra
        .piglin
        .gold_less_player
        .is_some_and(|uuid| w.selected_player().is_some_and(|p| p.uuid == uuid))
        && attackable(m, w, Who::Player, true)
    {
        return Some(Who::Player);
    }
    None
}
/// `PiglinAi.isNearestValidAttackTarget`: the held target is the one
/// `findNearestValidAttackTarget` now picks.
pub(super) fn piglin_is_nearest_valid_attack_target(m: &mut Mob, w: &MobWorld) -> bool {
    m.ai.target.is_some() && piglin_find_nearest_valid_attack_target(m, w) == m.ai.target
}
/// `PiglinBruteAi.findNearestValidAttackTarget` for the player: the nearest
/// visible attackable player, unless an `ANGRY_AT` mob stands ahead of it.
pub(super) fn brute_player_gate(m: &Mob, w: &MobWorld) -> bool {
    !angry_mob_valid(m, w)
}
/// The brute's nemesis branch: after its anger and player branches, so it
/// is suppressed while a visible attackable player stands, whatever the
/// player goal's interval roll.
pub(super) fn brute_nemesis_gate(m: &Mob, w: &MobWorld) -> bool {
    !angry_mob_valid(m, w) && !angry_player_valid(m, w) && !player_visible_attackable(m, w)
}
/// `PiglinBruteAi.findNearestValidAttackTarget`, whole and in its order:
/// the `ANGRY_AT` entity attackable ignoring line of sight, else the
/// nearest visible attackable player, else the nearest visible nemesis.
pub(super) fn brute_find_nearest_valid_attack_target(m: &mut Mob, w: &MobWorld) -> Option<Who> {
    brute_angry_branch(m, w)
        .or_else(|| player_visible_attackable(m, w).then_some(Who::Player))
        .or_else(|| nearest_visible_nemesis(m, w))
}
/// `PiglinBruteAi.isNearestValidAttackTarget`: the held target is the one
/// `findNearestValidAttackTarget` now picks.
pub(super) fn brute_is_nearest_valid_attack_target(m: &mut Mob, w: &MobWorld) -> bool {
    m.ai.target.is_some() && brute_find_nearest_valid_attack_target(m, w) == m.ai.target
}
/// `BackUpIfTooClose.create(5, 0.75)` of `PiglinAi.initFightActivity`, behind
/// `hasCrossbow`: with no walk target and the attack target in sight within 5
/// blocks, look at it and strafe backwards every tick. It takes no flags so the
/// crossbow goal keeps aiming meanwhile.
#[derive(Clone, Debug)]
pub(super) struct BackUpIfTooClose;
impl BackUpIfTooClose {
    pub(super) fn too_close(m: &mut Mob, cx: &mut Cx) -> Option<[f64; 3]> {
        if m.extra.main_hand_id() != Some("minecraft:crossbow") || !m.ai.nav.is_done() {
            return None;
        }
        let who = m.ai.target?;
        let t = cx.w.target_info(who)?;
        if !t.position.closer_than(m.position, 5.0) || !m.sees(cx.w, who) {
            return None;
        }
        Some([t.position.x, t.eye_y, t.position.z])
    }
}
impl Goal for BackUpIfTooClose {
    goal_clone!();
    fn flags(&self) -> u8 {
        0
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        Self::too_close(m, cx).is_some()
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.can_use(m, cx)
    }
    fn every_tick(&self) -> bool {
        true
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let Some(eye) = Self::too_close(m, cx) else {
            return;
        };
        m.look_at(eye);
        m.ai.mov.strafe(-0.75, 0.0);
        m.yaw = crate::mobs::control::rotate_if_necessary(m.yaw, m.head_yaw, 0.0);
    }
}

/// The melee fight activity's walk sink. Unlike `MeleeAttackGoal`, it tries
/// the next walk after the last one ends even if the target has not moved.
#[derive(Clone, Debug, Default)]
pub(super) struct FightMelee {
    pub(super) walk: bool,
    pub(super) path_target: [i32; 3],
    pub(super) path_end: Option<i64>,
    pub(super) retry: i32,
    pub(super) next_attack: i64,
}

/// `StopAttackingIfTargetInvalid.isTiredOfTryingToReachTarget`: the
/// can't-reach time is over 200 ticks old.
pub(super) fn tired_of_reaching(m: &Mob, cx: &Cx) -> bool {
    m.extra
        .piglin
        .cant_reach_since
        .is_some_and(|since| cx.w.game_time - since > 200)
}

impl FightMelee {
    /// `MoveToTargetSink.tryComputePath`: even a partial path is usable; only
    /// a missing one calls for a random step towards the target. The primary
    /// path's reach decides `CANT_REACH_WALK_TARGET_SINCE`: a reaching path
    /// erases it, any other outcome stamps it (once) with this tick.
    pub(super) fn path_to_target(
        m: &mut Mob,
        cx: &mut Cx,
        block: [i32; 3],
    ) -> Option<crate::mobs::path::Path> {
        let primary = m.create_path_to(cx.w, block, 0);
        let can_reach = primary.as_ref().is_some_and(|p| p.reached);
        let path = primary.or_else(|| {
            let toward = [
                f64::from(block[0]) + 0.5,
                f64::from(block[1]),
                f64::from(block[2]) + 0.5,
            ];
            let step = m.default_random_pos_towards(cx.w, 10, 7, toward, f64::from(PI / 2.0))?;
            m.create_path_to(cx.w, block_of(Vec3::new(step[0], step[1], step[2])), 0)
        });
        if can_reach {
            m.extra.piglin.cant_reach_since = None;
        } else if m.extra.piglin.cant_reach_since.is_none() {
            m.extra.piglin.cant_reach_since = Some(cx.w.game_time);
        }
        path
    }

    /// `MoveToTargetSink.checkExtraStartConditions`: core tries the walk
    /// queued by fight last tick, before fight updates that memory again.
    pub(super) fn try_start_walk(
        &mut self,
        m: &mut Mob,
        cx: &mut Cx,
        block: [i32; 3],
        reached: bool,
    ) {
        // `MoveToTargetSink.checkExtraStartConditions`: a reached target
        // erases the can't-reach time even with no path under way, so a
        // target that comes to the piglin is not dropped by an old stamp.
        if reached {
            m.extra.piglin.cant_reach_since = None;
        }
        if self.path_end.is_some() || !self.walk {
            return;
        }
        if self.retry > 0 {
            self.retry -= 1;
        } else if !reached && let Some(path) = Self::path_to_target(m, cx, block) {
            let duration = 150 + cx.level.random().next_int_bound(101).unwrap_or(0);
            self.path_end = Some(cx.w.game_time + i64::from(duration));
            self.path_target = block;
            m.nav_move_to_path(cx.w, Some(path), 1.0);
        }
    }

    /// `MoveToTargetSink.tick`: an active path is kept until it ends, the
    /// walk is erased, or the live target has moved more than two blocks.
    pub(super) fn tick_walk(&mut self, m: &mut Mob, cx: &mut Cx, block: [i32; 3], reached: bool) {
        let Some(end) = self.path_end else { return };
        if cx.w.game_time > end || m.ai.nav.is_done() || !self.walk || reached {
            // A reached walk erases the can't-reach time (`checkExtraStartConditions`).
            if reached {
                m.extra.piglin.cant_reach_since = None;
            }
            if self.walk && !reached && m.ai.nav.stuck {
                self.retry = cx.level.random().next_int_bound(40).unwrap_or(0);
            }
            self.path_end = None;
            self.walk = false;
            m.nav_stop();
        } else if block
            .into_iter()
            .zip(self.path_target)
            .map(|(a, b)| (f64::from(a) - f64::from(b)).powi(2))
            .sum::<f64>()
            > 4.0
            && let Some(path) = Self::path_to_target(m, cx, block)
        {
            self.path_target = block;
            m.nav_move_to_path(cx.w, Some(path), 1.0);
        }
    }
}

impl Goal for FightMelee {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | LOOK
    }
    fn name(&self) -> &'static str {
        "MeleeAttack"
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        m.target_info(cx.w).is_some_and(|t| {
            t.alive && t.can_be_seen_as_enemy && !t.creative && m.within_home_at(t.position)
        })
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        // `StopAttackingIfTargetInvalid`: tired of trying to reach the target.
        !tired_of_reaching(m, cx) && self.can_use(m, cx)
    }
    fn start(&mut self, m: &mut Mob, _cx: &mut Cx) {
        // `StartAttacking` setting the target erased the can't-reach time.
        m.extra.piglin.cant_reach_since = None;
        m.ai.aggressive = true;
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        // `StopAttackingIfTargetInvalid`: a creative player is no target, and
        // neither is one the piglin has given up reaching.
        if tired_of_reaching(m, cx)
            || m.target_info(cx.w)
                .is_some_and(|t| t.is_player && t.creative)
        {
            m.set_ai_target(cx.w, None);
        }
        self.path_end = None;
        self.walk = false;
        m.ai.aggressive = false;
        m.nav_stop();
    }
    fn every_tick(&self) -> bool {
        true
    }
    /// `SetWalkTargetFromAttackTargetIfTargetOutOfReach.create`: stop walking
    /// only when the attack target is both visible and within attack range.
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let Some(who) = m.ai.target else { return };
        let Some(t) = cx.w.target_info(who) else {
            return;
        };
        let block = block_of(t.position);
        let reached = block == block_of(m.position);
        self.try_start_walk(m, cx, block, reached);

        m.look_at_speed([t.position.x, t.eye_y, t.position.z], 30.0, 30.0);
        // `SetWalkTargetFromAttackTargetIfTargetOutOfReach`: the walk stops
        // only at attack range. This goal's production users are a melee
        // piglin (`NoMeleeWithSpear` keeps it off while a crossbow is held;
        // the crossbow piglin's walk-stop is `crossbow_goal`'s) and a brute
        // (`Mob.canUseNonMeleeWeapon` is always false), so for both the
        // attack range is melee range.
        let can_hit = m.sees(cx.w, who) && m.within_melee_range(cx.w, &t);
        self.walk = !can_hit;
        // `MeleeAttack.create(20)`: the memory expires on the 21st tick.
        let now = i64::from(m.age);
        if can_hit && now >= self.next_attack {
            self.next_attack = now + 21;
            m.swing();
            crate::mobs::ai::do_hurt_target(m, who, cx);
        }
        self.tick_walk(m, cx, block, reached);
    }
}

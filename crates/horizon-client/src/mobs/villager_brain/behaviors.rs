// Included in villager_brain.rs: behaviour state machine (Gate, B, Retry, lifecycle transitions).
/// A memory a gate or behaviour conditions on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mem {
    VisibleBabies,
    InteractionTarget,
    BreedTarget,
    Home,
}
fn mem_present(m: &Mob, which: Mem) -> bool {
    let Some(mm) = mem_ref(m) else { return false };
    match which {
        Mem::VisibleBabies => mm.visible_villager_babies.present(),
        Mem::InteractionTarget => mm.interaction_target.present(),
        Mem::BreedTarget => mm.breed_target.present(),
        Mem::Home => mm.home.present(),
    }
}
fn mem_erase(m: &mut Mob, which: Mem) {
    let mm = mem(m);
    match which {
        Mem::VisibleBabies => mm.visible_villager_babies.clear(),
        Mem::InteractionTarget => mm.interaction_target.clear(),
        Mem::BreedTarget => mm.breed_target.clear(),
        Mem::Home => mm.home.clear(),
    }
}

fn shuffle_kids(random: &mut LegacyRandom, kids: &mut [(B, i32, f64)]) {
    // ShufflingList.shuffle: a fresh weight for each entry in the
    // current order, then a stable sort.
    for k in kids.iter_mut() {
        let r = random.next_float();
        k.2 = -horizon_core::jmath::pow(f64::from(r), f64::from(1.0_f32 / k.1 as f32));
    }
    kids.sort_by(|a, b| a.2.total_cmp(&b.2));
}

/// `GateBehavior`: `RunOne` (shuffled, run one) and the ordered gates.
#[derive(Clone, Debug)]
struct Gate {
    running: bool,
    /// Entry condition: this memory must be absent.
    absent: Option<Mem>,
    /// Erased when the gate stops.
    erase: Option<Mem>,
    shuffled: bool,
    random: LegacyRandom,
    kids: Vec<(B, i32, f64)>,
}
impl Gate {
    fn run_one(seed: i64, kids: Vec<(B, i32)>) -> Self {
        Self {
            running: false,
            absent: None,
            erase: None,
            shuffled: true,
            random: LegacyRandom::new(seed),
            kids: kids.into_iter().map(|(b, w)| (b, w, 0.0)).collect(),
        }
    }
    fn ordered(seed: i64, erase: Mem, kid: B) -> Self {
        Self {
            running: false,
            absent: None,
            erase: Some(erase),
            shuffled: false,
            random: LegacyRandom::new(seed),
            kids: vec![(kid, 1, 0.0)],
        }
    }
    fn try_start(&mut self, m: &mut Mob, cx: &mut Bx) -> bool {
        if self.absent.is_some_and(|a| mem_present(m, a)) {
            return false;
        }
        self.running = true;
        if self.shuffled {
            shuffle_kids(&mut self.random, &mut self.kids);
        }
        for k in &mut self.kids {
            if !k.0.running() && k.0.try_start(m, cx) {
                break;
            }
        }
        true
    }
    fn tick_or_stop(&mut self, m: &mut Mob, cx: &mut Bx) {
        for k in &mut self.kids {
            if k.0.running() {
                k.0.tick_or_stop(m, cx);
            }
        }
        if !self.kids.iter().any(|k| k.0.running()) {
            self.do_stop(m, cx);
        }
    }
    fn do_stop(&mut self, m: &mut Mob, cx: &mut Bx) {
        self.running = false;
        for k in &mut self.kids {
            if k.0.running() {
                k.0.do_stop(m, cx);
            }
        }
        if let Some(e) = self.erase {
            mem_erase(m, e);
        }
    }
}

/// `SetEntityLookTarget`'s predicates.
#[derive(Clone, Copy, Debug, PartialEq)]
enum LookAt {
    Species(Species),
    Player,
    Category(&'static str),
}
/// `InteractWith`'s targets.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Interact {
    Villager,
    BreedVillager,
    Cat,
}
/// The fixed behaviours whose only state is their running flag (OneShots
/// stop in the same tick).
#[derive(Clone, Debug)]
enum B {
    Swim(Timed),
    InteractWithDoor {
        running: bool,
        last_node: Option<PathNode>,
        cooldown: i32,
    },
    LookAtTargetSink(Timed),
    PanicTrigger(Timed),
    WakeUp(bool),
    ReactToBell(bool),
    SetRaidStatus(bool),
    ValidatePoi {
        running: bool,
        filter: PoiFilter,
        which: PoiMem,
    },
    MoveToTargetSink {
        t: Timed,
        cooldown: i32,
        path: Option<Path>,
        last_target: Option<[i32; 3]>,
        speed: f32,
    },
    PoiCompetitorScan(bool),
    FollowTradingPlayer(Timed),
    GoToWantedItem(bool),
    AcquirePoi {
        running: bool,
        filter: PoiFilter,
        /// The memory filled (and checked absent): job site, home, meeting.
        poi: PoiFilter,
        only_adult: bool,
        event: bool,
        next: i64,
        retries: Vec<([i32; 3], Retry)>,
    },
    GoToPotentialJobSite(Timed),
    YieldJobSite(bool),
    AssignProfession(bool),
    ResetProfession(bool),
    Gate(Box<Gate>),
    InteractWith {
        running: bool,
        kind: Interact,
    },
    VillageBoundStroll {
        running: bool,
        speed: f32,
        xz: i32,
        y: i32,
    },
    WalkToLookTarget(bool),
    JumpOnBed {
        t: Timed,
        bed: Option<[i32; 3]>,
        time_left: i32,
        jumps: i32,
        cooldown: i32,
    },
    DoNothing(Timed),
    GiveGiftToHero {
        t: Timed,
        until_next: i32,
        given: bool,
        started: i64,
    },
    SetLookAndInteract(bool),
    ShowTrades {
        t: Timed,
        look_time: i32,
        /// `playerItemStack` (outer `None`: null) and `displayItems`,
        /// `cycleCounter`, `displayIndex`.
        player_item: Option<Option<std::sync::Arc<str>>>,
        items: Vec<crate::items::ItemStack>,
        cycle: i32,
        index: usize,
    },
    TradeWithVillager(Timed),
    MakeLove {
        t: Timed,
        birth: i64,
    },
    LookAtEntity {
        running: bool,
        what: LookAt,
    },
    UpdateActivity(bool),
    /// A mod's behavior (arismoko/horizon#824), wrapped by `mod_behaviors`.
    Mod(super::mod_behaviors::ModBehavior),
    WorkAtPoi {
        t: Timed,
        last_check: i64,
        /// `WorkAtComposter` (a farmer's package) rather than `WorkAtPoi`.
        composter: bool,
    },
    StrollAroundPoi {
        running: bool,
        next_ok: i64,
        max_dist: i32,
        which: PoiMem,
    },
    StrollToPoi {
        running: bool,
        next_ok: i64,
    },
    StrollToPoiList {
        running: bool,
        next_ok: i64,
    },
    HarvestFarmland {
        t: Timed,
        next_ok: i64,
        target: Option<[i32; 3]>,
        valid: Vec<[i32; 3]>,
        worked: i32,
    },
    UseBonemeal {
        t: Timed,
        next_work: i64,
        last_session: i64,
        worked: i32,
        crop: Option<[i32; 3]>,
    },
    WalkToBlockMemory {
        running: bool,
        which: PoiMem,
        speed: f32,
        close: i32,
        too_far: i32,
        too_long: i64,
    },
    SleepInBed {
        t: Timed,
        next_ok: i64,
    },
    ClosestHomeAsWalkTarget {
        running: bool,
        last_update: i64,
        cache: Vec<([i32; 3], i64)>,
    },
    InsideBrownianWalk {
        running: bool,
        random: LegacyRandom,
    },
    GoToClosestVillage(bool),
    TriggerGate {
        running: bool,
        random: LegacyRandom,
        kids: Vec<(B, i32, f64)>,
    },
    SocializeAtBell(bool),
    CalmDown(bool),
    WalkAwayFrom {
        running: bool,
        hostile: bool,
    },
    RingBell(bool),
    ResetRaidStatus(bool),
    /// `BehaviorBuilder.sequence(triggerIf(raid condition), then)`.
    RaidSequence {
        running: bool,
        victory: bool,
        then: Box<B>,
    },
    MoveToSkySeeingSpot {
        running: bool,
        speed: f32,
    },
    Celebrate(Timed),
    LocateHidingPlace {
        running: bool,
        radius: i32,
        speed: f32,
        close: i32,
    },
    SetHiddenState {
        running: bool,
        hidden: i32,
    },
    PlayTag(bool),
}
/// `AcquirePoi.JitteredLinearRetry`.
#[derive(Clone, Copy, Debug, Default)]
struct Retry {
    previous: i64,
    next: i64,
    delay: i32,
}
impl Retry {
    fn new(cx: &mut Bx, now: i64) -> Self {
        let mut r = Self::default();
        r.mark(cx, now);
        r
    }
    fn mark(&mut self, cx: &mut Bx, now: i64) {
        self.previous = now;
        let suggested = self.delay + cx.level.random().next_int_bound(40).unwrap_or(0) + 40;
        self.delay = suggested.min(400);
        self.next = now + i64::from(self.delay);
    }
}

fn one(f: impl FnOnce() -> bool, running: &mut bool) -> bool {
    let r = f();
    if r {
        *running = true;
    }
    r
}

impl B {
    fn running(&self) -> bool {
        match self {
            B::Swim(t)
            | B::LookAtTargetSink(t)
            | B::PanicTrigger(t)
            | B::FollowTradingPlayer(t)
            | B::GoToPotentialJobSite(t)
            | B::DoNothing(t)
            | B::TradeWithVillager(t)
            | B::Celebrate(t) => t.running,
            B::MoveToTargetSink { t, .. }
            | B::GiveGiftToHero { t, .. }
            | B::ShowTrades { t, .. }
            | B::WorkAtPoi { t, .. }
            | B::HarvestFarmland { t, .. }
            | B::UseBonemeal { t, .. }
            | B::JumpOnBed { t, .. }
            | B::MakeLove { t, .. }
            | B::SleepInBed { t, .. } => t.running,
            B::InteractWithDoor { running, .. }
            | B::ValidatePoi { running, .. }
            | B::AcquirePoi { running, .. }
            | B::InteractWith { running, .. }
            | B::VillageBoundStroll { running, .. }
            | B::LookAtEntity { running, .. }
            | B::StrollAroundPoi { running, .. }
            | B::StrollToPoi { running, .. }
            | B::StrollToPoiList { running, .. }
            | B::WalkToBlockMemory { running, .. }
            | B::ClosestHomeAsWalkTarget { running, .. }
            | B::InsideBrownianWalk { running, .. }
            | B::TriggerGate { running, .. }
            | B::WalkAwayFrom { running, .. }
            | B::RaidSequence { running, .. }
            | B::MoveToSkySeeingSpot { running, .. }
            | B::LocateHidingPlace { running, .. }
            | B::SetHiddenState { running, .. } => *running,
            B::WakeUp(r)
            | B::ReactToBell(r)
            | B::SetRaidStatus(r)
            | B::PoiCompetitorScan(r)
            | B::GoToWantedItem(r)
            | B::YieldJobSite(r)
            | B::AssignProfession(r)
            | B::ResetProfession(r)
            | B::WalkToLookTarget(r)
            | B::SetLookAndInteract(r)
            | B::UpdateActivity(r)
            | B::GoToClosestVillage(r)
            | B::SocializeAtBell(r)
            | B::CalmDown(r)
            | B::RingBell(r)
            | B::ResetRaidStatus(r)
            | B::PlayTag(r) => *r,
            B::Mod(e) => e.running(),
            B::Gate(g) => g.running,
        }
    }
    /// `OneShot` behaviours stop at their first tick.
    fn one_shot_stop(&mut self) -> bool {
        match self {
            B::InteractWithDoor { running, .. }
            | B::ValidatePoi { running, .. }
            | B::AcquirePoi { running, .. }
            | B::InteractWith { running, .. }
            | B::VillageBoundStroll { running, .. }
            | B::LookAtEntity { running, .. }
            | B::StrollAroundPoi { running, .. }
            | B::StrollToPoi { running, .. }
            | B::StrollToPoiList { running, .. }
            | B::WalkToBlockMemory { running, .. }
            | B::ClosestHomeAsWalkTarget { running, .. }
            | B::InsideBrownianWalk { running, .. }
            | B::TriggerGate { running, .. }
            | B::WalkAwayFrom { running, .. }
            | B::RaidSequence { running, .. }
            | B::MoveToSkySeeingSpot { running, .. }
            | B::LocateHidingPlace { running, .. }
            | B::SetHiddenState { running, .. }
            | B::GoToClosestVillage(running)
            | B::SocializeAtBell(running)
            | B::CalmDown(running)
            | B::RingBell(running)
            | B::ResetRaidStatus(running)
            | B::PlayTag(running)
            | B::WakeUp(running)
            | B::ReactToBell(running)
            | B::SetRaidStatus(running)
            | B::PoiCompetitorScan(running)
            | B::GoToWantedItem(running)
            | B::YieldJobSite(running)
            | B::AssignProfession(running)
            | B::ResetProfession(running)
            | B::WalkToLookTarget(running)
            | B::SetLookAndInteract(running)
            | B::UpdateActivity(running) => {
                *running = false;
                true
            }
            _ => false,
        }
    }

    /// A trigger gate or raid sequence tries a child and immediately stops a OneShot.
    fn trigger(&mut self, m: &mut Mob, cx: &mut Bx) -> bool {
        let fired = self.try_start(m, cx);
        self.one_shot_stop();
        fired
    }

    fn try_start(&mut self, m: &mut Mob, cx: &mut Bx) -> bool {
        let now = cx.now;
        match self {
            B::Gate(g) => g.try_start(m, cx),
            B::Mod(e) => e.try_start(m, cx.w, cx.level.random(), cx.now),
            // -- Behaviours with a duration.
            B::Swim(t) => {
                if !swim_condition(m) {
                    return false;
                }
                t.begin(cx.level.random(), cx.now);
                true
            }
            B::LookAtTargetSink(t) => {
                if !mem(m).look_target.present() {
                    return false;
                }
                t.begin(cx.level.random(), cx.now);
                true
            }
            B::PanicTrigger(t) => danger::panic_trigger(m, cx, t),
            B::MoveToTargetSink {
                t,
                cooldown,
                path,
                last_target,
                speed,
            } => {
                let Some(walk) = movement::path_to_target(m, cx.w, now, cooldown, path, speed)
                else {
                    return false;
                };
                *last_target = walk.target.block(cx.w);
                t.begin(cx.level.random(), cx.now);
                // start
                mem(m).path.set_opt(path.clone());
                m.nav_move_to_path(cx.w, path.clone(), f64::from(*speed));
                true
            }
            B::FollowTradingPlayer(t) => social::follow_player(m, cx, t),
            B::GoToPotentialJobSite(t) => sites::go_to_potential_job_site(m, cx, t),
            B::JumpOnBed {
                t,
                bed,
                time_left,
                jumps,
                cooldown,
            } => rest::jump_on_bed(m, cx, t, bed, time_left, jumps, cooldown),
            B::DoNothing(t) => {
                t.begin(cx.level.random(), cx.now);
                true
            }
            B::GiveGiftToHero {
                t,
                until_next,
                given,
                started,
            } => social::give_gift_to_hero(m, cx, t, until_next, given, started),
            B::ShowTrades {
                t,
                look_time,
                cycle,
                index,
                ..
            } => social::show_trades(m, cx, t, look_time, cycle, index),
            B::TradeWithVillager(t) => social::trade_with_villager(m, cx, t),
            B::MakeLove { t, birth } => social::make_love(m, cx, t, birth),
            B::WorkAtPoi {
                t,
                last_check,
                composter,
            } => sites::work_at_poi(m, cx, t, last_check, *composter),
            B::HarvestFarmland {
                t,
                next_ok,
                target,
                valid,
                ..
            } => sites::harvest_farmland(m, cx, t, *next_ok, target, valid),
            B::UseBonemeal {
                t,
                next_work,
                last_session,
                worked,
                crop,
            } => sites::use_bonemeal(m, cx, t, next_work, *last_session, worked, crop),
            // -- OneShots.
            B::InteractWithDoor {
                running,
                last_node,
                cooldown,
            } => one(
                || movement::interact_with_door(m, cx, last_node, cooldown),
                running,
            ),
            B::WakeUp(r) => one(|| rest::wake_up(m, cx), r),
            B::ReactToBell(r) => one(|| danger::react_to_bell(m), r),
            B::SetRaidStatus(r) => one(|| danger::set_raid_status(m, cx), r),
            B::ValidatePoi {
                running,
                filter,
                which,
            } => validate_poi(m, cx, *filter, which, running),
            B::PoiCompetitorScan(r) => one(|| scan_job_competitors(m, cx), r),
            B::GoToWantedItem(r) => one(|| movement::go_to_wanted_item(m), r),
            B::AcquirePoi {
                running,
                filter,
                poi,
                only_adult,
                event,
                next,
                retries,
            } => {
                if !sites::acquisition_due(m, cx, *poi, *only_adult, next) {
                    return false;
                }
                sites::acquire_poi(m, cx, *filter, *poi, *event, retries, running)
            }
            B::YieldJobSite(r) => one(|| yield_job_site(m, cx), r),
            B::AssignProfession(r) => assign_profession(m, cx, r),
            B::ResetProfession(r) => one(|| reset_profession(m, cx), r),
            B::InteractWith { running, kind } => {
                one(|| social::interact_with(m, cx.w, *kind), running)
            }
            B::VillageBoundStroll {
                running,
                speed,
                xz,
                y,
            } => movement::village_bound_stroll(m, cx.w, *speed, *xz, *y, running),
            B::WalkToLookTarget(r) => one(|| movement::walk_to_look_target(m), r),
            B::SetLookAndInteract(r) => one(|| social::set_look_and_interact(m, cx.w), r),
            B::LookAtEntity { running, what } => {
                one(|| social::look_at_entity(m, cx.w, *what), running)
            }
            B::UpdateActivity(r) => {
                brain_mut(m).update_from_schedule(cx.w.game_time, cx.w.day_time);
                *r = true;
                true
            }
            B::StrollAroundPoi {
                running,
                next_ok,
                max_dist,
                which,
            } => one(
                || movement::stroll_around_poi(m, cx.w, now, *which, *max_dist, next_ok),
                running,
            ),
            B::StrollToPoi { running, next_ok } => {
                one(|| movement::stroll_to_poi(m, now, next_ok), running)
            }
            B::StrollToPoiList { running, next_ok } => {
                movement::stroll_to_poi_list(m, cx, next_ok, running)
            }
            B::WalkToBlockMemory {
                running,
                which,
                speed,
                close,
                too_far,
                too_long,
            } => {
                let r = walk_to_block_memory(m, cx, *which, *speed, *close, *too_far, *too_long);
                *running = r;
                r
            }
            B::SleepInBed { t, next_ok } => rest::sleep_in_bed(m, cx, t, *next_ok),
            B::ClosestHomeAsWalkTarget {
                running,
                last_update,
                cache,
            } => rest::closest_home_as_walk_target(m, cx, last_update, cache, running),
            B::InsideBrownianWalk { running, random } => {
                one(|| movement::inside_brownian_walk(m, cx.w, random), running)
            }
            B::GoToClosestVillage(r) => movement::go_to_closest_village(m, cx.w, r),
            B::TriggerGate {
                running,
                random,
                kids,
            } => {
                shuffle_kids(random, kids);
                for k in kids {
                    if k.0.trigger(m, cx) {
                        break;
                    }
                }
                *running = true;
                true
            }
            B::SocializeAtBell(r) => one(|| social::socialize_at_bell(m, cx), r),
            B::CalmDown(r) => danger::calm_down(m, cx.w, r),
            B::WalkAwayFrom { running, hostile } => {
                one(|| danger::walk_away_from(m, cx.w, *hostile), running)
            }
            B::RingBell(r) => one(|| danger::ring_bell(m, cx), r),
            B::ResetRaidStatus(r) => one(|| danger::reset_raid_status(m, cx), r),
            B::RaidSequence {
                running,
                victory,
                then,
            } => danger::raid_sequence(m, cx, *victory, then, running),
            B::MoveToSkySeeingSpot { running, speed } => one(
                || movement::move_to_sky_seeing_spot(m, cx.w, *speed),
                running,
            ),
            B::Celebrate(t) => danger::celebrate(m, cx, t),
            B::LocateHidingPlace {
                running,
                radius,
                speed,
                close,
            } => one(
                || danger::locate_hiding_place(m, cx.w, *radius, *speed, *close),
                running,
            ),
            B::SetHiddenState { running, hidden } => {
                one(|| danger::set_hidden_state(m, cx, hidden), running)
            }
            B::PlayTag(r) => one(|| social::play_tag(m, cx), r),
        }
    }

    fn tick_or_stop(&mut self, m: &mut Mob, cx: &mut Bx) {
        if self.one_shot_stop() {
            return;
        }
        let now = cx.now;
        match self {
            B::Gate(g) => g.tick_or_stop(m, cx),
            B::Mod(e) => e.tick_or_stop(m, cx.w, cx.now),
            B::Swim(t) => {
                if now > t.end || !swim_condition(m) {
                    self.do_stop(m, cx);
                } else if m.random.next_float() < 0.8 {
                    m.ai.jump = true;
                }
            }
            B::LookAtTargetSink(t) => {
                let visible = match mem(m).look_target.value() {
                    Some(look) => tracker_visible(m, cx.w, look),
                    None => false,
                };
                if now > t.end || !visible {
                    self.do_stop(m, cx);
                } else if let Some(at) = mem(m).look_target.value().and_then(|l| l.position(cx.w)) {
                    m.look_at(at);
                }
            }
            B::PanicTrigger(t) => {
                if now > t.end || !panic_condition(m) {
                    self.do_stop(m, cx);
                } else {
                    let next_check = &mut brain_mut(m).panic_next_check;
                    if *next_check == i64::MIN {
                        *next_check = ceil_multiple(now, 100);
                    }
                    if now >= *next_check {
                        *next_check = next_multiple(now, 100);
                        cx.events.push(MobEvent::GolemCheck {
                            mob: m.id,
                            needed: 3,
                        });
                    }
                }
            }
            B::MoveToTargetSink {
                t,
                path,
                last_target,
                speed,
                ..
            } => {
                let still = path.is_some()
                    && last_target.is_some()
                    && mem(m)
                        .walk_target
                        .value()
                        .is_some_and(|walk| !m.ai.nav.is_done() && !reached(m, cx.w, &walk));
                if now > t.end || !still {
                    self.do_stop(m, cx);
                    return;
                }
                // tick
                let has_nav_path = m.ai.nav.path.is_some();
                if !same_path(path.as_ref(), m.ai.nav.path.as_ref()) {
                    let new_path = m.ai.nav.path.clone();
                    *path = new_path.clone();
                    mem(m).path.set_opt(new_path);
                }
                if has_nav_path
                    && let Some(last) = *last_target
                    && let Some(walk) = mem(m).walk_target.value()
                    && let Some(now_target) = walk.target.block(cx.w)
                {
                    let d = manhattan_sq(now_target, last);
                    if d > 4 && compute_path(m, cx.w, cx.now, &walk, path, speed, cant_reach) {
                        *last_target = Some(now_target);
                        mem(m).path.set_opt(path.clone());
                        m.nav_move_to_path(cx.w, path.clone(), f64::from(*speed));
                    }
                }
            }
            B::FollowTradingPlayer(_) => {
                if !follow_trading_condition(m, cx.w) {
                    self.do_stop(m, cx);
                } else {
                    follow_trading_player(m);
                }
            }
            B::GoToPotentialJobSite(t) => {
                let site = mem(m).potential_job_site.value();
                if now > t.end || site.is_none() {
                    self.do_stop(m, cx);
                } else if let Some(p) = site {
                    let mm = mem(m);
                    mm.look_target.set(Tracker::Block(p));
                    mm.walk_target.set(WalkTarget::block(p, 0.5, 1));
                }
            }
            B::JumpOnBed {
                bed,
                time_left,
                jumps,
                cooldown,
                ..
            } => {
                let w = cx.w;
                let here = block_of(m.position);
                let jumpable = |p: [i32; 3]| {
                    w.has_tag(
                        "minecraft:villager_babies_can_jump_on_bed",
                        w.block_name(p[0], p[1], p[2]),
                    )
                };
                let on_or_over = jumpable(here) || jumpable([here[0], here[1] - 1, here[2]]);
                let still = m.is_baby()
                    && bed.is_some_and(jumpable)
                    && (on_or_over || *time_left > 0)
                    && (!on_or_over || *jumps > 0);
                if !still {
                    self.do_stop(m, cx);
                    return;
                }
                if !on_or_over {
                    *time_left -= 1;
                } else if *cooldown > 0 {
                    *cooldown -= 1;
                } else if jumpable(here) {
                    m.ai.jump = true;
                    *jumps -= 1;
                    *cooldown = 5;
                }
            }
            B::DoNothing(t) => {
                if now > t.end {
                    self.do_stop(m, cx);
                }
            }
            B::GiveGiftToHero {
                t, given, started, ..
            } => {
                if now > t.end || !hero_visible(m, cx.w) || *given {
                    self.do_stop(m, cx);
                    return;
                }
                let Some(p) = cx.w.selected_player().cloned() else {
                    return;
                };
                mem(m).look_target.set(Tracker::Entity(Who::Player, true));
                let close = {
                    let a = block_of(p.position);
                    let b = block_of(m.position);
                    let d = (a[0] - b[0]).pow(2) + (a[1] - b[1]).pow(2) + (a[2] - b[2]).pow(2);
                    f64::from(d) < 25.0
                };
                if close {
                    if now - *started > 20 {
                        cx.events.push(MobEvent::ThrowGift {
                            table: super::villager::gift_table(m, cx.w.mob_maps),
                            from: [m.position.x, m.eye_y() - 0.3, m.position.z],
                            to: [p.position.x, p.position.y, p.position.z],
                        });
                        *given = true;
                    }
                } else {
                    let mm = mem(m);
                    mm.look_target.set(Tracker::Entity(Who::Player, true));
                    mm.walk_target.set(WalkTarget {
                        target: Tracker::Entity(Who::Player, true),
                        speed: 0.5,
                        close: 5,
                    });
                }
            }
            B::ShowTrades {
                t,
                look_time,
                player_item,
                items,
                cycle,
                index,
            } => {
                let still = show_trades_condition(m, cx.w)
                    && *look_time > 0
                    && mem(m).interaction_target.present();
                if now > t.end || !still {
                    self.do_stop(m, cx);
                    return;
                }
                if let Some(target) = mem(m).interaction_target.value() {
                    mem(m).look_target.set(Tracker::Entity(target, true));
                }
                // findItemsToDisplay: the trades the player's item pays for.
                let current = cx.w.selected_player().and_then(|p| p.main_hand.clone());
                // getOffers makes the trades on first use: the level rolls
                // them, and the cost is compared from the next tick on.
                let unset = m.extra.trade.as_ref().is_none_or(|t| t.unset);
                if current.is_some() && unset {
                    cx.events.push(MobEvent::VillagerOffers { mob: m.id });
                } else if player_item.as_ref() != Some(&current) {
                    *player_item = Some(current.clone());
                    items.clear();
                    if let Some(held) = &current {
                        if let Some(trade) = &m.extra.trade {
                            for offer in &trade.offers {
                                if !offer.out_of_stock()
                                    && (offer.base_cost_a.stack.item == *held
                                        || offer
                                            .cost_b
                                            .as_ref()
                                            .is_some_and(|c| c.stack.item == *held))
                                {
                                    items.push(offer.result.clone());
                                }
                            }
                        }
                        if let Some(first) = items.first() {
                            *look_time = 900;
                            m.extra.set_main_hand_stack(Some(first.clone()));
                            super::finalize::set_drop_chance(
                                m,
                                super::equip::Slot::MainHand.index(),
                                0.0,
                            );
                        }
                    }
                }
                if !items.is_empty() {
                    // displayCyclingItems
                    if items.len() >= 2 {
                        *cycle += 1;
                        if *cycle >= 40 {
                            *index += 1;
                            *cycle = 0;
                            if *index > items.len() - 1 {
                                *index = 0;
                            }
                            m.extra.set_main_hand_stack(Some(items[*index].clone()));
                            super::finalize::set_drop_chance(
                                m,
                                super::equip::Slot::MainHand.index(),
                                0.0,
                            );
                        }
                    }
                } else {
                    // clearHeldItem; no offer matches: look for a while only.
                    m.extra.set_main_hand(None);
                    super::finalize::set_drop_chance(
                        m,
                        super::equip::Slot::MainHand.index(),
                        0.085,
                    );
                    *look_time = (*look_time).min(40);
                }
                *look_time -= 1;
            }
            B::TradeWithVillager(t) => {
                if now > t.end || !villager_target_valid(m, cx.w, Mem::InteractionTarget) {
                    self.do_stop(m, cx);
                    return;
                }
                if let Some(target) = mem(m).interaction_target.value()
                    && let Some(i) = cx.w.target_info(target)
                    && i.position.distance_squared(m.position) <= 5.0
                {
                    let Who::Mob(other) = target else { return };
                    lock_gaze(m, target, cx);
                    cx.events.push(MobEvent::VillagerMeet { mob: m.id, other });
                }
            }
            B::MakeLove { birth, .. } => {
                if now > *birth || !breeding_possible(m, cx.w) {
                    self.do_stop(m, cx);
                    return;
                }
                let Some(target) = mem(m).breed_target.value() else {
                    return;
                };
                let Who::Mob(partner) = target else { return };
                if cx
                    .w
                    .target_info(target)
                    .is_some_and(|t| t.position.distance_squared(m.position) <= 5.0)
                {
                    lock_gaze(m, target, cx);
                    if now >= *birth {
                        // The parent's half happens in its own tick: it eats,
                        // takes a bed for the child, picks its type and rests.
                        super::villager::eat_and_digest_in(m, cx.w);
                        let child = take_bed_for_child(m, cx.w).map(|bed| {
                            // Villager.getBreedOffspring: half the biome's type,
                            // a quarter each parent's, custom type id included.
                            let roll = m.random.next_double();
                            let inherited_from = if roll < 0.5 {
                                None
                            } else if roll < 0.75 {
                                Some(m.id)
                            } else {
                                Some(partner)
                            };
                            m.extra.age = 6000;
                            (bed, inherited_from)
                        });
                        cx.events.push(MobEvent::VillagerBirth {
                            parent: m.id,
                            partner,
                            child,
                        });
                    } else if m.random.next_int_bound(35).unwrap_or(1) == 0 {
                        // Entity event 12 for the partner, then this villager:
                        // AbstractVillager.addParticlesAroundSelf(HEART).
                        let mut bodies = Vec::new();
                        if let Some(t) = cx.w.target_info(target) {
                            let (min, max) = (t.bounds.min_position(), t.bounds.max_position());
                            bodies.push((partner, t.position, max.x - min.x, max.y - min.y));
                        }
                        bodies.push((
                            m.id,
                            m.position,
                            f64::from(m.width()),
                            f64::from(m.height()),
                        ));
                        for (mob, feet, width, height) in bodies {
                            cx.events.push(MobEvent::AroundSelf {
                                mob,
                                event: 12,
                                kind: "heart",
                                feet: [feet.x, feet.y, feet.z],
                                width,
                                height,
                                burst: crate::particles::Burst::VILLAGER,
                            });
                        }
                    }
                }
            }
            B::WorkAtPoi { t, .. } => {
                let still = mem(m)
                    .job_site
                    .value()
                    .is_some_and(|site| closer_to_center(site, m.position, 1.73));
                if now > t.end || !still {
                    self.do_stop(m, cx);
                }
            }
            B::HarvestFarmland {
                t,
                next_ok,
                target,
                valid,
                worked,
            } => {
                if now > t.end || *worked >= 200 {
                    self.do_stop(m, cx);
                    return;
                }
                if target.is_none_or(|p| closer_to_center(p, m.position, 1.0)) {
                    harvest_tick(m, cx, next_ok, target, valid);
                    *worked += 1;
                }
            }
            B::SleepInBed { .. } => {
                let still = mem(m).home.value().is_some_and(|bed| {
                    brain_mut(m).is_active(Act::Rest)
                        && m.position.y > f64::from(bed[1]) + 0.4
                        && closer_to_center(bed, m.position, 1.14)
                });
                if !still {
                    self.do_stop(m, cx);
                }
            }
            B::Celebrate(t) => {
                if now > t.end || !super::villager::raid_nearby(m) {
                    self.do_stop(m, cx);
                    return;
                }
                if m.random.next_int_bound(100).unwrap_or(1) == 0 {
                    m.voice("entity.villager.celebrate", cx.events);
                }
                if m.random.next_int_bound(200).unwrap_or(1) == 0
                    && no_blocks_above(m, cx.w, block_of(m.position))
                {
                    let color = m.random.next_int_bound(16).unwrap_or(0) as usize;
                    let flight = m.random.next_int_bound(3).unwrap_or(0) as u8;
                    cx.events.push(MobEvent::Firework {
                        at: [m.position.x, m.eye_y(), m.position.z],
                        color,
                        flight,
                    });
                }
            }
            B::UseBonemeal {
                t,
                next_work,
                worked,
                crop,
                ..
            } => {
                // canStillUse: fewer than 80 work cycles and a crop to work on.
                if now > t.end || *worked >= 80 || crop.is_none() {
                    self.do_stop(m, cx);
                    return;
                }
                let Some(p) = *crop else { return };
                if now >= *next_work && closer_to_center(p, m.position, 1.0) {
                    // BoneMealItem.growCrop with the villager's bone meal; the
                    // game grows it and, when it did, calls `bonemeal_grown`.
                    if super::villager::ext(m)
                        .is_some_and(|e| e.count_item("minecraft:bone_meal") > 0)
                    {
                        cx.events.push(MobEvent::Bonemeal { mob: m.id, pos: p });
                    }
                    *worked += 1;
                }
            }
            _ => {}
        }
    }

    fn do_stop(&mut self, m: &mut Mob, cx: &mut Bx) {
        if self.one_shot_stop() {
            return;
        }
        let now = cx.now;
        match self {
            B::Gate(g) => g.do_stop(m, cx),
            B::Mod(e) => e.do_stop(m, cx.w),
            B::Swim(t) | B::DoNothing(t) => t.running = false,
            B::PanicTrigger(t) => {
                t.running = false;
                let panicking = panic_condition(m);
                let next_check = &mut brain_mut(m).panic_next_check;
                if !panicking {
                    *next_check = i64::MIN;
                } else if cx.delta == 1 && now >= *next_check {
                    // Match vanilla when ticking every tick: a 60-tick duration stop on an exact
                    // multiple of 100 does not retroactively fire on the restart tick.
                    *next_check = next_multiple(now, 100);
                }
            }
            B::JumpOnBed {
                t,
                bed,
                time_left,
                jumps,
                cooldown,
            } => {
                t.running = false;
                *bed = None;
                *time_left = 0;
                *jumps = 0;
                *cooldown = 0;
            }
            B::SleepInBed { t, next_ok } => {
                t.running = false;
                if super::villager::sleeping(m) {
                    super::villager::stop_sleeping(m, cx.w, cx.events);
                    mem(m).last_woken.set(now);
                    *next_ok = now + 40;
                }
            }
            B::Celebrate(t) => {
                t.running = false;
                brain_mut(m).update_from_schedule(cx.w.game_time, cx.w.day_time);
            }
            B::LookAtTargetSink(t) => {
                t.running = false;
                mem(m).look_target.clear();
            }
            B::MoveToTargetSink {
                t, cooldown, path, ..
            } => {
                t.running = false;
                if let Some(walk) = mem(m).walk_target.value()
                    && !reached(m, cx.w, &walk)
                    && m.ai.nav.stuck
                {
                    *cooldown = cx.level.random().next_int_bound(40).unwrap_or(0);
                }
                m.nav_stop();
                let mm = mem(m);
                mm.walk_target.clear();
                mm.path.clear();
                *path = None;
            }
            B::FollowTradingPlayer(t) => {
                t.running = false;
                let mm = mem(m);
                mm.walk_target.clear();
                mm.look_target.clear();
            }
            B::GoToPotentialJobSite(t) => {
                t.running = false;
                mem(m).potential_job_site.clear();
                super::villager::clear_memory_dimension(m, "minecraft:potential_job_site");
            }
            B::GiveGiftToHero { t, until_next, .. } => {
                t.running = false;
                *until_next = 600 + cx.level.random().next_int_bound(6001).unwrap_or(0);
                let mm = mem(m);
                mm.interaction_target.clear();
                mm.walk_target.clear();
                mm.look_target.clear();
            }
            B::ShowTrades { t, player_item, .. } => {
                t.running = false;
                mem(m).interaction_target.clear();
                // clearHeldItem
                m.extra.set_main_hand(None);
                super::finalize::set_drop_chance(m, super::equip::Slot::MainHand.index(), 0.085);
                *player_item = None;
            }
            B::TradeWithVillager(t) => {
                t.running = false;
                mem(m).interaction_target.clear();
            }
            B::MakeLove { t, .. } => {
                t.running = false;
                mem(m).breed_target.clear();
            }
            B::UseBonemeal {
                t, last_session, ..
            } => {
                t.running = false;
                m.extra.set_main_hand(None);
                *last_session = i64::from(m.age);
            }
            B::WorkAtPoi { t, .. } => t.running = false,
            B::HarvestFarmland {
                t, next_ok, worked, ..
            } => {
                t.running = false;
                *worked = 0;
                let mm = mem(m);
                mm.look_target.clear();
                mm.walk_target.clear();
                *next_ok = now + 40;
            }
            _ => {}
        }
    }
}

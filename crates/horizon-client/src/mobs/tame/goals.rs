/// `LandOnOwnersShoulderGoal`: a standing parrot, 100 ticks old, lands on
/// the shoulder of the owner it touches; the host does the landing.
#[derive(Clone, Debug)]
struct LandOnOwnersShoulder;
impl Goal for LandOnOwnersShoulder {
    goal_clone!();
    fn flags(&self) -> u8 {
        0
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        // ShoulderRidingEntity.canSitOnShoulder: rideCooldownCounter > 100.
        is_owner(m, cx.w)
            && owner(m, cx.w).is_some_and(|(_, _, spectator)| !spectator)
            && !m.extra.sitting
            && m.age > 100
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        // `!isInSittingPose()`: an ordered parrot still in the water may land.
        if !m.extra.sitting_pose
            && m.extra.leash.is_none()
            && is_owner(m, cx.w)
            && cx
                .w
                .selected_player()
                .is_some_and(|p| m.bounds().intersects(p.bounds))
        {
            cx.events
                .push(cx.w.route_player_event(MobEvent::ParrotToShoulder { mob: m.id }));
        }
    }
}
/// `NonTameRandomTargetGoal`: a tameable mob's prey target, only while it is
/// wild. Vanilla re-tests the subclass selector while hunting, so a baby
/// turtle that enters water stops being hunted.
#[derive(Clone, Debug)]
struct NonTameTarget(NearestTarget);
impl NonTameTarget {
    fn new(inner: NearestTarget) -> Self {
        Self(inner.named("NonTameRandomTargetGoal"))
    }
    fn prey_matches(prey: &Prey, who: Who, w: &MobWorld) -> bool {
        match prey {
            Prey::Player => who == Who::Player,
            Prey::Species(list) => match who {
                Who::Player => false,
                Who::Mob(id) => w.seen(id).is_some_and(|s| list.contains(&s.species)),
            },
            Prey::Filter(f) => match who {
                Who::Player => false,
                Who::Mob(id) => w.seen(id).is_some_and(f),
            },
            Prey::PlayerOrSpecies(list) => match who {
                Who::Player => true,
                Who::Mob(id) => w.seen(id).is_some_and(|s| list.contains(&s.species)),
            },
            Prey::InLevel(f) => match who {
                Who::Player => false,
                Who::Mob(id) => w.seen(id).is_some_and(|s| f(s, w)),
            },
        }
    }
}
impl Goal for NonTameTarget {
    goal_clone!();
    fn flags(&self) -> u8 {
        self.0.flags()
    }
    fn name(&self) -> &'static str {
        "NonTameRandomTargetGoal"
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        !m.extra.tame && self.0.can_use(m, cx)
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let Some(who) = m.ai.target else {
            return false;
        };
        Self::prey_matches(&self.0.prey, who, cx.w) && self.0.can_continue(m, cx)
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
/// `Turtle.BABY_ON_LAND_SELECTOR`: a baby turtle out of water.
pub(super) fn baby_turtle_on_land(s: &super::Seen) -> bool {
    s.species == Species::Turtle && s.baby && !s.in_water
}
/// `Wolf.PREY_SELECTOR`: sheep, rabbits and foxes.
fn wolf_prey(s: &super::Seen) -> bool {
    matches!(s.species, Species::Sheep | Species::Rabbit | Species::Fox)
}

/// `TamableAnimal.TamableAnimalPanicGoal`: the wrapped `PanicGoal` is built
/// with the damage tag its species fears (`#panic_environmental_causes` for a
/// wolf, the default `#panic_causes` for a cat or parrot), and a panic
/// teleports a pet to a far owner.
#[derive(Clone, Debug)]
struct TamePanic(Panic);
impl Goal for TamePanic {
    goal_clone!();
    fn flags(&self) -> u8 {
        self.0.flags()
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.0.can_use(m, cx)
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.0.can_continue(m, cx)
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.start(m, cx)
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.stop(m, cx)
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        if !unable_to_move_to_owner(m, cx.w)
            && owner_distance_sqr(m, cx.w).is_some_and(|d| d >= 144.0)
        {
            teleport_to_owner(m, cx.w);
        }
        self.0.tick(m, cx);
    }
}
/// `SitWhenOrderedToGoal`.
#[derive(Clone, Debug)]
struct SitWhenOrdered;
impl Goal for SitWhenOrdered {
    goal_clone!();
    fn flags(&self) -> u8 {
        JUMP | MOVE
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if !m.extra.tame && !m.extra.sitting {
            return false;
        }
        if m.fluids.in_water || !m.on_ground {
            return false;
        }
        // A pet left behind waits where it is, ordered to sit or not.
        if owner_away(m, cx.w) {
            return true;
        }
        match owner_distance_sqr(m, cx.w) {
            None => m.extra.sitting,
            Some(d) => {
                let attacked = owner_view(m, cx.w).is_some_and(|p| p.hurt_by.is_some());
                !(d < 144.0 && attacked) && m.extra.sitting
            }
        }
    }
    fn can_continue(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        m.extra.sitting
    }
    /// `SitWhenOrderedToGoal.start`: stop and sit. A wolf's begging tilt is
    /// `BegGoal`'s to end, and a cat lying down gets up when its relax goal
    /// stops.
    fn start(&mut self, m: &mut Mob, _: &mut Cx) {
        m.nav_stop();
        m.extra.sitting_pose = true;
    }
    /// `SitWhenOrderedToGoal.stop`.
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        m.extra.sitting_pose = false;
    }
}
/// `Wolf.WolfAvoidEntityGoal`: untamed wolves flee llamas.
#[derive(Clone, Debug)]
struct AvoidLlamas(super::goals::AvoidEntity);
impl AvoidLlamas {
    fn new() -> Self {
        Self(super::goals::AvoidEntity::new(
            super::goals::Avoid::Species(vec![Species::Llama, Species::TraderLlama]),
            24.0,
            1.5,
            1.5,
        ))
    }
}
/// `Wolf.WolfAvoidEntityGoal`: a wild wolf runs from a llama, the more
/// likely the stronger it is (`strength >= random.nextInt(5)`), and drops
/// its target while it does.
impl Goal for AvoidLlamas {
    goal_clone!();
    fn name(&self) -> &'static str {
        "WolfAvoidEntityGoal"
    }
    fn flags(&self) -> u8 {
        self.0.flags()
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if !self.0.can_use(m, cx) {
            return false;
        }
        // Seen.secondary_variant is the llama's strength (`variant2`).
        let Some(strength) = self
            .0
            .found
            .and_then(|id| cx.w.seen(id))
            .map(|s| s.secondary_variant)
        else {
            return false;
        };
        !m.extra.tame && i32::from(strength) >= m.random.next_int_bound(5).unwrap_or(0)
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.0.can_continue(m, cx)
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        m.set_ai_target(cx.w, None);
        self.0.start(m, cx)
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.stop(m, cx)
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        m.set_ai_target(cx.w, None);
        self.0.tick(m, cx)
    }
}
/// `FollowOwnerGoal(speed, startDistance, stopDistance)`.
#[derive(Clone, Debug)]
struct FollowOwner {
    speed: f64,
    start: f64,
    stop: f64,
    recalc: i32,
}
impl FollowOwner {
    fn new(speed: f64, start: f64, stop: f64) -> Self {
        Self {
            speed,
            start,
            stop,
            recalc: 0,
        }
    }
}
impl Goal for FollowOwner {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | LOOK
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let Some(d) = owner_distance_sqr(m, cx.w) else {
            return false;
        };
        !unable_to_move_to_owner(m, cx.w) && d >= self.start * self.start
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if m.ai.nav.is_done() || unable_to_move_to_owner(m, cx.w) {
            return false;
        }
        owner_distance_sqr(m, cx.w).is_some_and(|d| d > self.stop * self.stop)
    }
    fn start(&mut self, m: &mut Mob, _: &mut Cx) {
        self.recalc = 0;
        m.set_malus(super::path::PathType::Water, 0.0);
    }
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        m.nav_stop();
        let water = super::path::PathType::Water.malus();
        m.set_malus(super::path::PathType::Water, water);
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let Some((at, eye, _)) = owner(m, cx.w) else {
            return;
        };
        let far = m.distance_sqr(at) >= 144.0;
        if !far {
            let max = m.max_head_x_rot();
            m.look_at_speed([at.x, eye, at.z], 10.0, max);
        }
        self.recalc -= 1;
        if self.recalc <= 0 {
            self.recalc = reduced(10);
            if far {
                teleport_to_owner(m, cx.w);
            } else {
                m.nav_move_to_entity(cx.w, [at.x, at.y, at.z], 0, self.speed);
            }
        }
    }
}
/// `LivingEntity.canBeSeenAsEnemy` of a mob: alive and not
/// `Entity.isInvulnerable`, nor playing dead (`Axolotl.canBeSeenAsEnemy`).
fn can_be_seen_as_enemy(s: &super::Seen) -> bool {
    s.alive && !s.invulnerable && !s.playing_dead
}
/// Whether an owner-defence goal's player or mob target is still there to
/// attack: a player victim by the UUID the record named (the generic
/// `Who::Player` target alone would read the selected player instead), a
/// mob victim while it can be seen as an enemy (`LivingEntity.canAttack`).
fn owner_target_alive(m: &Mob, w: &MobWorld, record: Option<(HurtWho, i64)>) -> bool {
    match record {
        // `TargetGoal.canContinueToUse`: the target must still be attackable
        // — alive, in survival or adventure, not on peaceful, and not an
        // ally of the owner (the pet's team is its owner's).
        Some((HurtWho::Player(uuid), _)) => {
            m.ai.target == Some(Who::Player)
                && w.difficulty.base != 0
                && owner_view(m, w).is_some_and(|owner| {
                    w.player_by_uuid(uuid).is_some_and(|p| {
                        p.alive
                            && !p.creative
                            && !p.spectator
                            && !p.hidden
                            && !allied(&owner.team, &p.team)
                    })
                })
        }
        _ => m.ai.target.is_some_and(|who| match who {
            Who::Mob(id) if w.seen(id).is_some_and(|s| !can_be_seen_as_enemy(s)) => false,
            _ => w.target_info(who).is_some_and(|t| t.alive),
        }),
    }
}
fn start_owner_target(
    m: &mut Mob,
    w: &MobWorld,
    record: Option<(HurtWho, i64)>,
    timestamp: &mut i64,
) {
    if let Some((who, at)) = record {
        if let HurtWho::Player(uuid) = who {
            select_hurt_player(w.player_selection, uuid);
        }
        m.set_ai_target(w, Some(who.who()));
        *timestamp = at;
    }
}

/// `OwnerHurtByTargetGoal`: attack what hurt the owner.
#[derive(Clone, Debug, Default)]
struct OwnerHurtBy {
    timestamp: i64,
    /// The owner's hurt record `can_use` accepted, for `start`/`can_continue`.
    record: Option<(HurtWho, i64)>,
}
impl Goal for OwnerHurtBy {
    goal_clone!();
    fn flags(&self) -> u8 {
        TARGET
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if !m.extra.tame || m.extra.sitting {
            return false;
        }
        let Some(record @ (who, at)) = owner_view(m, cx.w).and_then(|p| p.hurt_by) else {
            return false;
        };
        let accepted = at != self.timestamp && wants_to_attack(m, cx.w, who);
        self.record = accepted.then_some(record);
        accepted
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        owner_target_alive(m, cx.w, self.record)
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        start_owner_target(m, cx.w, self.record, &mut self.timestamp);
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.record = None;
        m.set_ai_target(cx.w, None);
    }
}
/// `OwnerHurtTargetGoal`: attack what the owner attacks.
#[derive(Clone, Debug, Default)]
struct OwnerHurt {
    timestamp: i64,
    /// The owner's hurt record `can_use` accepted, for `start`/`can_continue`.
    record: Option<(HurtWho, i64)>,
}
impl Goal for OwnerHurt {
    goal_clone!();
    fn flags(&self) -> u8 {
        TARGET
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if !m.extra.tame || m.extra.sitting {
            return false;
        }
        let Some(record @ (who, at)) = owner_view(m, cx.w).and_then(|p| p.last_hurt) else {
            return false;
        };
        let accepted = at != self.timestamp && wants_to_attack(m, cx.w, who);
        self.record = accepted.then_some(record);
        accepted
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        owner_target_alive(m, cx.w, self.record)
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        start_owner_target(m, cx.w, self.record, &mut self.timestamp);
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.record = None;
        m.set_ai_target(cx.w, None);
    }
}
/// Make the tick's selected player the victim the owner's record named, so
/// everything downstream that acts on `Who::Player` (melee, leaps, the
/// tick's player binding) reaches that player, not the owner or whoever
/// was nearer. Without a tick selection there is no other player to
/// switch to.
fn select_hurt_player(
    selection: Option<&super::player_selection::PlayerSelection>,
    uuid: [i32; 4],
) {
    if let Some(selection) = selection
        && let Some(player) = selection.by_uuid(uuid)
    {
        selection.select(player.entity_id);
    }
}
/// `Wolf.wantsToAttack`, in vanilla's branch order: never creepers, ghasts
/// or armor stands; a wolf only when untame or another owner's; a player
/// only past the PvP/team test; a tamed `AbstractHorse` of any kind (horses,
/// donkeys, mules, llamas and trader llamas, the undead horses, camels and
/// camel husks); and any other tamed `TamableAnimal` (cats, parrots,
/// nautili), whoever owns it.
fn wants_to_attack(m: &Mob, w: &MobWorld, who: HurtWho) -> bool {
    match who {
        HurtWho::Mob(id) => wants_to_attack_mob(m, w, id),
        HurtWho::Player(uuid) => wants_to_attack_player(m, w, uuid),
    }
}
/// `Wolf.wantsToAttack`'s player branch: the named player, never the owner
/// themself, alive and in survival or adventure, only past
/// `owner.canHarmPlayer(victim)` — the `pvp` rule on and their teams
/// allowing it (`ServerPlayer.canHarmPlayer`, `Player.canHarmPlayer`).
/// A victim this tick does not see cannot be taken as a target here.
fn wants_to_attack_player(m: &Mob, w: &MobWorld, uuid: [i32; 4]) -> bool {
    let Some(owner) = owner_view(m, w) else {
        return false;
    };
    player_victim_accepted(
        owner,
        w.player_by_uuid(uuid),
        uuid,
        w.pvp,
        w.difficulty.base,
    )
}
/// The player branch over the views alone: never the owner themself, a
/// victim this tick sees, alive and in survival or adventure, off peaceful
/// (`LivingEntity.canAttack` refuses a player target there), and only past
/// `canHarmPlayer`.
fn player_victim_accepted(
    owner: &PlayerView,
    victim: Option<&PlayerView>,
    uuid: [i32; 4],
    pvp: bool,
    difficulty_base: u8,
) -> bool {
    if owner.uuid == uuid {
        return false;
    }
    let Some(victim) = victim else {
        return false;
    };
    difficulty_base != 0
        && victim.alive
        && !victim.creative
        && !victim.spectator
        && !victim.hidden
        && can_harm_player(pvp, owner, victim)
}
/// Whether two players are on the same scoreboard team.
fn allied(
    a: &Option<(std::sync::Arc<str>, bool)>,
    b: &Option<(std::sync::Arc<str>, bool)>,
) -> bool {
    matches!((a, b), (Some((na, _)), Some((nb, _))) if na == nb)
}
/// The goals ask `canAttack(target, TargetingConditions.DEFAULT)` before
/// `wantsToAttack`, and DEFAULT refuses an allied target outright — the
/// pet's team is its owner's (`TamableAnimal.considersEntityAsAlly`), so
/// a player on the owner's team is never taken, friendly fire or not.
/// Past that gate, `ServerPlayer.canHarmPlayer` asks the `pvp` rule (its
/// team test can no longer refuse: non-allies always pass it).
fn can_harm_player(pvp: bool, owner: &PlayerView, victim: &PlayerView) -> bool {
    pvp && !allied(&owner.team, &victim.team)
}
/// `Wolf.wantsToAttack` for a mob target.
fn wants_to_attack_mob(m: &Mob, w: &MobWorld, id: u32) -> bool {
    if id == m.id {
        return false;
    }
    let Some(s) = w.seen(id) else {
        return false;
    };
    // The goals ask `TargetingConditions.DEFAULT` first, a combat test:
    // `LivingEntity.canAttack` refuses what cannot be seen as an enemy.
    if !can_be_seen_as_enemy(s) {
        return false;
    }
    match s.species {
        Species::Creeper | Species::Ghast => false,
        Species::Wolf => !s.tame || s.owner != m.extra.owner,
        Species::Cat | Species::Parrot | Species::Nautilus | Species::ZombieNautilus => !s.tame,
        Species::Horse
        | Species::Donkey
        | Species::Mule
        | Species::Llama
        | Species::TraderLlama
        | Species::SkeletonHorse
        | Species::ZombieHorse
        | Species::Camel
        | Species::CamelHusk => !s.tame,
        _ => true,
    }
}
/// `BegGoal`: tilt the head at a player holding something interesting.
#[derive(Clone, Debug)]
struct Beg {
    food: std::sync::Arc<[String]>,
    ticks: i32,
    /// `BegGoal.player`, among the level's.
    player: Option<super::PlayerKey>,
}
impl Beg {
    fn interesting(&self, w: &MobWorld) -> bool {
        let Some(p) = self.player.and_then(|key| w.player_view(key)) else {
            return false;
        };
        let held = |i: &Option<std::sync::Arc<str>>| {
            // `BegGoal.playerHoldingInteresting`: a bone or food, tame or not.
            i.as_deref()
                .is_some_and(|i| i == "minecraft:bone" || self.food.iter().any(|f| f == i))
        };
        p.alive && (held(&p.main_hand) || held(&p.off_hand))
    }
}
impl Goal for Beg {
    goal_clone!();
    fn flags(&self) -> u8 {
        LOOK
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        // `getNearestPlayer(begTargeting, wolf)`: the nearest of every player
        // of the level (an owner or not), then whether they hold something.
        let at = m.position;
        self.player = cx.w.nearest_player(m, at, |m, w| {
            w.selected_player()
                .is_some_and(|p| p.alive && !p.spectator && m.distance_sqr(p.position) <= 64.0)
        });
        self.player.is_some() && self.interesting(cx.w)
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.player
            .and_then(|key| cx.w.player_view(key))
            .is_some_and(|p| p.alive && m.distance_sqr(p.position) <= 64.0)
            && self.ticks > 0
            && self.interesting(cx.w)
    }
    fn start(&mut self, m: &mut Mob, _: &mut Cx) {
        m.extra.flag = true;
        self.ticks = reduced(40 + m.random.next_int_bound(40).unwrap_or(0));
    }
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        m.extra.flag = false;
        self.player = None;
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        if let Some(p) = self.player.and_then(|key| cx.w.player_view(key)) {
            let max = m.max_head_x_rot();
            m.look_at_speed([p.position.x, p.eye[1], p.position.z], 10.0, max);
        }
        self.ticks -= 1;
    }
}

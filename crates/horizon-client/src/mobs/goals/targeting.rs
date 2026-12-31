//! Target acquisition and retention goals (`NearestTarget`, `HurtByTarget`, and
//! `Mob` targeting/visibility helpers).
use super::*;

impl Mob {
    pub fn target_info(&self, w: &MobWorld) -> Option<TargetInfo> {
        self.ai.target.and_then(|t| w.target_info(t))
    }
    /// Sensing.hasLineOfSight (cached per tick in vanilla).
    pub fn sees(&mut self, w: &MobWorld, who: Who) -> bool {
        if let Some(v) = self.ai.seen_cache.iter().find(|(k, _)| *k == who) {
            return v.1;
        }
        // Vanilla caches both outcomes for the tick (seen/unseen sets,
        // cleared by Sensing.tick, mirrored by the seen_cache clear in the
        // mob tick): an absent target and a blind ravager cache false here
        // too, instead of re-resolving the target on every call.
        let v = match w
            .target_info(who)
            .filter(|_| !super::super::ravager::blind(self))
        {
            Some(t) => {
                let eye = Vec3::new(self.position.x, self.eye_y(), self.position.z);
                w.line_of_sight_for(
                    Some(self.position.y),
                    eye,
                    Vec3::new(t.position.x, t.eye_y, t.position.z),
                )
            }
            None => false,
        };
        self.ai.seen_cache.push((who, v));
        v
    }
    /// Mob.isWithinMeleeAttackRange: the box inflated by sqrt(2.04) - 0.6, or
    /// for an active item with `attack_range` (the spears) by its
    /// `effectiveMaxRange` for a mob (`max_reach * mob_factor`), and not
    /// within its `effectiveMinRange` (`min_reach * mob_factor`).
    pub fn within_melee_range(&self, w: &MobWorld, t: &TargetInfo) -> bool {
        self.melee_reaches(w, t.hitbox)
    }
    /// [`Self::within_melee_range`] for a target's box (`getHitbox`).
    pub fn melee_reaches(&self, w: &MobWorld, target: Aabb) -> bool {
        // getVehicle().getBoundingBox() now: a mob vehicle's box as the
        // snapshot has it after its own tick, else the box positionRider
        // left for this same vehicle (a boat, a minecart, primed TNT).
        let vehicle = self.extra.mount.and_then(|v| {
            w.seen(v)
                .map(|s| s.bounds)
                .or_else(|| self.extra.seat.filter(|s| s.0 == v).map(|s| s.2))
        });
        self.melee_reaches_beside(vehicle, target)
    }
    /// [`Self::melee_reaches`] with the vehicle's box given.
    pub fn melee_reaches_beside(&self, vehicle: Option<Aabb>, target: Aabb) -> bool {
        let (max, min) = match self.active_attack_range() {
            Some((max, min)) => (f64::from(max), f64::from(min)),
            None => (2.04f32.sqrt() as f64 - 0.6, 0.0),
        };
        let reaches = |range: f64| self.attack_box(range, vehicle).intersects(target);
        reaches(max) && (min <= 0.0 || !reaches(min))
    }
    /// The active item's `attack_range` for a mob: `effectiveMaxRange` and
    /// `effectiveMinRange` (`max_reach` and `min_reach` times `mob_factor`).
    /// A patch on the held stack wins (`!minecraft:attack_range` removes it;
    /// the codec's defaults are 0, 3 and a factor of 1); else the spears'.
    fn active_attack_range(&self) -> Option<(f32, f32)> {
        let item = self.active_item()?;
        let patch = (self.extra.main_hand_id() == Some(item))
            .then(|| self.extra.main_hand_stack().and_then(|s| s.data()))
            .flatten();
        if patch.is_some_and(|d| d.other("!minecraft:attack_range").is_some()) {
            return None;
        }
        if let Some(range) = patch.and_then(|d| d.other("minecraft:attack_range")) {
            let float = |key: &str, default: f32| match range.get(key) {
                Some(horizon_core::nbt::Tag::Float(bits)) => f32::from_bits(*bits),
                Some(horizon_core::nbt::Tag::Double(bits)) => f64::from_bits(*bits) as f32,
                Some(horizon_core::nbt::Tag::Int(v)) => *v as f32,
                _ => default,
            };
            let factor = float("mob_factor", 1.0);
            return Some((
                float("max_reach", 3.0) * factor,
                float("min_reach", 0.0) * factor,
            ));
        }
        crate::spear::Kinetic::of(item).map(|_| {
            let r = &crate::spear::REACH;
            (r.max * r.mob_factor, r.min * r.mob_factor)
        })
    }
    /// `LivingEntity.getActiveItem`: the item being used, else the main hand's.
    pub fn active_item(&self) -> Option<&str> {
        if super::super::spear_use::is_using_item(self) && self.extra.using_off_hand {
            self.extra.off_hand_id()
        } else {
            self.extra.main_hand_id()
        }
    }
    /// Whether the species is a `TamableAnimal` (not the horses and llamas,
    /// which are tamed another way).
    pub fn is_tamable_animal(&self) -> bool {
        matches!(
            self.species(),
            Species::Wolf
                | Species::Cat
                | Species::Parrot
                | Species::Nautilus
                | Species::ZombieNautilus
        )
    }
    /// A `TamableAnimal` or an `AbstractHorse` (camels and llamas too): the
    /// mobs `isTame` (`isTamed`) and an owner belong to. An allay's liked
    /// player is kept as an owner but is not one.
    pub fn is_tamable(&self) -> bool {
        self.is_tamable_animal() || super::super::equine::is_equine(self.species())
    }
    /// Whether this mob sits, by its own vanilla test: `Panda.isSitting`,
    /// `Camel.isCamelSitting` (camel and camel husk), `Fox.isSitting`, and
    /// `TamableAnimal.isInSittingPose` (wolf, cat, parrot, nautilus, zombie
    /// nautilus). `None` for species with no sitting test of their own.
    pub fn sitting(&self) -> Option<bool> {
        match self.species() {
            Species::Fox => Some(super::super::fox::flag(self, super::super::fox::SITTING)),
            Species::Panda => Some(super::super::panda::is_sitting(self)),
            Species::Camel | Species::CamelHusk => Some(super::super::camel::sitting(self)),
            _ if self.is_tamable_animal() => Some(self.extra.sitting_pose),
            _ => None,
        }
    }
    /// `IronGolem.isPlayerCreated`: a golem a player built, which
    /// `IronGolem.canAttack` never lets attack a player.
    pub fn built_by_player(&self) -> bool {
        self.species() == Species::IronGolem && self.extra.player_created
    }
    /// `canAttack` for the player: a golem a player built never attacks
    /// players (`IronGolem.canAttack`), and a pet never attacks its owner
    /// (`TamableAnimal.canAttack`: `isOwnedBy`). In Peaceful nothing attacks a
    /// player (`LivingEntity.canAttack`, `TargetingConditions.test`: combat
    /// conditions fail when the difficulty is PEACEFUL).
    pub fn spares_players(&self, w: &MobWorld) -> bool {
        (w.difficulty.base == 0 && w.selected_player().is_some())
            || self.built_by_player()
            || (self.is_tamable_animal()
                && self.extra.tame
                && w.selected_player()
                    .is_some_and(|p| super::super::tame::owned_by(self.extra.owner, p.uuid)))
    }
    /// `canAttack` of any target: the player rules above, and
    /// `IronGolem.canAttack`'s refusal of creepers. The callers check that
    /// the target is alive and can be seen as an enemy.
    pub fn spares_target(&self, w: &MobWorld, who: Who) -> bool {
        // Dolphin.canAttack: a baby dolphin attacks nobody, so whatever hurt it
        // is never taken as its target.
        if self.species() == Species::Dolphin && self.is_baby() {
            return true;
        }
        match who {
            Who::Player => self.spares_players(w),
            Who::Mob(id) => {
                // `Mob.canAttack` refuses a Ghast for every mob (`refuses_attack_type`), and a mod can
                // switch a mob out of every selector (`BehaviourFlags::untargetable`).
                w.seen(id).is_some_and(|s| {
                    !s.targetable || refuses_attack_type(self.species(), s.species)
                })
            }
        }
    }
    /// The setter's own refusal (arismoko/horizon#1175), one rule both the write handle and
    /// a goal tick's `set_target` ask: a brain-backed species' target is its
    /// brain's to write (`getTarget` overrides it, arismoko/horizon#934). The read path does
    /// not ask this — it reads a brain's own target back.
    pub fn refuses_set_target(&self) -> bool {
        super::super::ai::brain_target(self).is_some()
    }
    /// Apply an AI target change after listeners have had a chance to alter it.
    pub fn set_ai_target(
        &mut self,
        w: &MobWorld,
        target: Option<Who>,
    ) -> super::super::TargetChange {
        let is_brain = super::super::ai::brain_target(self).is_some();
        let change = w.change_target(self, is_brain, target);
        if let super::super::TargetChange::Set(target) = change {
            self.set_target(target);
        }
        change
    }
    /// `Mob.asValidTarget` and the modeled `canAttack` overrides over the
    /// target's facts (arismoko/horizon#1175): one rule set both the write handle and a goal
    /// tick's view ask — the facts of the target, not where they were read.
    /// The warden's own override (`Warden.canTargetEntity`) reads the
    /// scoreboard and the world border, so the write handle answers it around
    /// this; a goal tick refuses the brain-backed warden before it.
    pub fn valid_target(&self, w: &MobWorld, target: &TargetFacts) -> bool {
        match target {
            TargetFacts::Mob {
                id,
                species,
                alive,
                invulnerable,
                baby,
            } => {
                // `asValidTarget`: dead, invulnerable and ghast targets never
                // store.
                if !*alive || *invulnerable || *species == Species::Ghast {
                    return false;
                }
                // Breeze.canAttack names only an iron golem.
                if self.species() == Species::Breeze && *species != Species::IronGolem {
                    return false;
                }
                // Illager.canAttack spares a baby villager or trader.
                if matches!(
                    self.species(),
                    Species::Evoker | Species::Vindicator | Species::Illusioner | Species::Pillager
                ) && matches!(*species, Species::Villager | Species::WanderingTrader)
                    && *baby
                {
                    return false;
                }
                // Creeper.canAttack never names a goat.
                if self.species() == Species::Creeper && *species == Species::Goat {
                    return false;
                }
                !self.spares_target(w, Who::Mob(*id))
            }
            TargetFacts::Player {
                alive,
                invulnerable,
                creative,
                spectator,
                uuid,
            } => {
                // The player rules the write handle always asked: a target
                // that cannot fight, Peaceful, a player-built golem, and a
                // pet never attacking its owner.
                *alive
                    && !*invulnerable
                    && !*creative
                    && !*spectator
                    && w.difficulty.base != 0
                    && !self.built_by_player()
                    && !(self.is_tamable_animal()
                        && self.extra.tame
                        && super::super::tame::owned_by(self.extra.owner, *uuid))
                    && !(self.species() == Species::Dolphin && self.is_baby())
            }
        }
    }
    /// TargetingConditions.forCombat().test for the player: alive, not
    /// creative or invulnerable (the ability, the `Invulnerable` flag or its
    /// window, as `PlayerView.invulnerable` folds them), within range scaled
    /// by visibility, optionally visible.
    pub fn can_target_player(&mut self, w: &MobWorld, range: f64, check_sight: bool) -> bool {
        let Some(p) = w.selected_player() else {
            return false;
        };
        if self.spares_players(w) {
            return false;
        }
        // TargetingConditions.isCombat: never an ally or a hidden player.
        if p.creative || p.invulnerable || p.hidden || p.allies.contains(&self.id) {
            return false;
        }
        self.player_in_range(w, range, check_sight, true)
    }
    /// forCombat().ignoreInvisibilityTesting() for the player: the check for
    /// a target the mob already has, which ignores the visibility scaling.
    pub fn can_keep_target_player(&mut self, w: &MobWorld, range: f64) -> bool {
        self.can_target_player_ignoring_visibility(w, range, true)
    }
    /// forCombat().ignoreInvisibilityTesting() for the player, with the
    /// line-of-sight test optional (the `*_IGNORE_LINE_OF_SIGHT` conditions
    /// drop it): alive, not creative, within the unscaled range.
    pub fn can_target_player_ignoring_visibility(
        &mut self,
        w: &MobWorld,
        range: f64,
        check_sight: bool,
    ) -> bool {
        let Some(p) = w.selected_player() else {
            return false;
        };
        if self.spares_players(w) {
            return false;
        }
        if p.creative || p.hidden || p.allies.contains(&self.id) {
            return false;
        }
        self.player_in_range(w, range, check_sight, false)
    }
    /// TargetingConditions.forNonCombat().range(range).test for the player
    /// (seen by anyone, within range scaled by visibility, in sight).
    pub fn can_see_player(&mut self, w: &MobWorld, range: f64) -> bool {
        self.player_in_range(w, range, true, true)
    }
    /// forNonCombat().ignoreInvisibilityTesting() for the player: a target
    /// the mob already has (`Sensor.isEntityTargetable`'s attack-target
    /// arm), seen by anyone within the unscaled range, in sight.
    pub fn can_see_player_ignoring_visibility(&mut self, w: &MobWorld, range: f64) -> bool {
        self.player_in_range(w, range, true, false)
    }
    /// `TargetingConditions.forNonCombat().range(range).ignoreLineOfSight()`
    /// for the player (still scaled by visibility).
    pub fn can_see_player_through_walls(&mut self, w: &MobWorld, range: f64) -> bool {
        self.player_in_range(w, range, false, true)
    }
    /// `scale` is `TargetingConditions.testInvisible`: scale the range by
    /// the player's visibility.
    fn player_in_range(
        &mut self,
        w: &MobWorld,
        range: f64,
        check_sight: bool,
        scale: bool,
    ) -> bool {
        let Some(p) = w.selected_player() else {
            return false;
        };
        if !p.alive || p.spectator || p.hidden {
            return false;
        }
        // LivingEntity.getVisibilityPercent
        let visibility = if scale {
            w.player_visibility(p, self.id, p.visibility_percent(&self.kind.id))
        } else {
            1.0
        };
        let dist = (range * visibility).max(2.0);
        if self.distance_sqr(p.position) > dist * dist {
            return false;
        }
        !check_sight || self.sees(w, Who::Player)
    }
}

/// What a target goal hunts.
#[derive(Clone, Debug)]
pub enum Prey {
    Player,
    Species(Vec<Species>),
    /// Any mob matching a predicate on its snapshot.
    Filter(fn(&Seen) -> bool),
    /// The player and the mobs of these species in one search, the nearest
    /// of them all (`LivingEntity.class` with a selector naming `Player` and
    /// some mob classes, as `GuardianAttackSelector`).
    PlayerOrSpecies(Vec<Species>),
    /// Any mob matching a predicate on its snapshot and the level, for a selector that reads
    /// what the level's packs bind (an entity type tag).
    InLevel(fn(&Seen, &MobWorld) -> bool),
}
/// NearestAttackableTargetGoal (+ TargetGoal's continue rules).
#[derive(Clone, Debug)]
pub struct NearestTarget {
    pub prey: Prey,
    pub must_see: bool,
    pub must_reach: bool,
    pub interval: i32,
    /// Extra condition on the attacker, checked after the random interval.
    pub when: Option<fn(&Mob, &MobWorld) -> bool>,
    /// Mobs closer than this squared distance are not picked
    /// (`GuardianAttackSelector`: `distanceToSqr > 9`).
    pub beyond_sqr: Option<f64>,
    /// A condition checked before anything else, by subclasses overriding
    /// `canUse` (SpiderTargetGoal: only in the dark).
    pub gate: Option<fn(&Mob, &MobWorld) -> bool>,
    /// The vanilla class name of a subclass (`Goal::name`).
    pub label: Option<&'static str>,
    /// `NearestAttackableTargetGoal.getTargetSearchArea` overridden: the box,
    /// from the attacker and its follow distance, that a mob's bounding box
    /// must touch to be a candidate (`ShulkerDefenseAttackGoal`). Players are
    /// found without it, as `findTarget` asks `getNearestPlayer`.
    pub area: Option<fn(&Mob, f64) -> Aabb>,
    pub(super) found: Option<Who>,
    pub(super) target_goal: TargetState,
}
#[derive(Clone, Debug)]
pub struct TargetState {
    unseen: i32,
    pub unseen_memory: i32,
    /// `TargetGoal.getFollowDistance` as a fraction of the follow range.
    pub follow_scale: f64,
}
impl Default for TargetState {
    fn default() -> Self {
        Self {
            unseen: 0,
            unseen_memory: 0,
            follow_scale: 1.0,
        }
    }
}
impl NearestTarget {
    pub fn new(prey: Prey, must_see: bool) -> Self {
        Self {
            prey,
            must_see,
            must_reach: false,
            interval: reduced(10),
            when: None,
            beyond_sqr: None,
            gate: None,
            label: None,
            area: None,
            found: None,
            target_goal: TargetState {
                unseen_memory: 60,
                ..Default::default()
            },
        }
    }
    pub fn player(must_see: bool) -> Self {
        Self::new(Prey::Player, must_see)
    }
    pub fn species(list: &[Species], must_see: bool) -> Self {
        Self::new(Prey::Species(list.to_vec()), must_see)
    }
    pub fn interval(mut self, i: i32) -> Self {
        self.interval = reduced(i);
        self
    }
    /// `TargetGoal.setUnseenMemoryTicks`.
    pub fn unseen_memory(mut self, ticks: i32) -> Self {
        self.target_goal.unseen_memory = ticks;
        self
    }
    /// Scale the follow distance (llamas hunt wolves within a quarter of it).
    pub fn follow_scale(mut self, scale: f64) -> Self {
        self.target_goal.follow_scale = scale;
        self
    }
    pub fn reach(mut self) -> Self {
        self.must_reach = true;
        self
    }
    pub fn when(mut self, f: fn(&Mob, &MobWorld) -> bool) -> Self {
        self.when = Some(f);
        self
    }
    pub fn beyond(mut self, distance_sqr: f64) -> Self {
        self.beyond_sqr = Some(distance_sqr);
        self
    }
    pub fn gate(mut self, f: fn(&Mob, &MobWorld) -> bool) -> Self {
        self.gate = Some(f);
        self
    }
    /// A subclass's `getTargetSearchArea`, for mob prey.
    pub fn search_area(mut self, f: fn(&Mob, f64) -> Aabb) -> Self {
        self.area = Some(f);
        self
    }
    /// A subclass's name, e.g. `NearestAttackableWitchTargetGoal`.
    pub fn named(mut self, label: &'static str) -> Self {
        self.label = Some(label);
        self
    }
}
/// `AbstractIllager.canAttack`: a baby `AbstractVillager` is never attacked.
fn illager_spares(attacker: Species, target: &Seen) -> bool {
    matches!(
        attacker,
        Species::Pillager | Species::Vindicator | Species::Evoker | Species::Illusioner
    ) && target.baby
        && matches!(target.species, Species::Villager | Species::WanderingTrader)
}
/// `Entity.isAlliedTo`: scoreboard teams and the two-way ally hooks used by illagers.
fn target_is_ally(
    w: &MobWorld,
    attacker_team: Option<&crate::scoreboard::Team>,
    attacker_is_illager: bool,
    attacker_is_illager_friend: bool,
    target_team: Option<&crate::scoreboard::Team>,
    target_seen: Option<&Seen>,
) -> bool {
    let scoreboard_ally =
        attacker_team.is_some_and(|own| crate::scoreboard::teams_allied(Some(own), target_team));
    let illager_ally = attacker_team.is_none()
        && target_team.is_none()
        && ((attacker_is_illager
            && target_seen
                .is_some_and(|s| w.entity_type_is("minecraft:illager_friends", &s.kind.id)))
            // `Entity.isAlliedTo` asks both entities, so a data-pack illager in the
            // friends tag is allied to a target that is itself an illager.
            || (attacker_is_illager_friend
                && target_seen.is_some_and(crate::mobs::llama::is_illager)));
    scoreboard_ally || illager_ally
}
/// `Mob.canAttackType` (`IronGolem.canAttackType`): a Ghast is never a mob's target, and a
/// Creeper never an iron golem's. `TargetingConditions.test` asks it when a target is found
/// and when it is kept.
pub fn refuses_attack_type(attacker: Species, target: Species) -> bool {
    target == Species::Ghast || (attacker == Species::IronGolem && target == Species::Creeper)
}

/// TargetGoal.canContinueToUse
pub fn target_continue(st: &mut TargetState, must_see: bool, m: &mut Mob, cx: &mut Cx) -> bool {
    let Some(who) = m.ai.target else { return false };
    let target_seen = match who {
        Who::Mob(id) => cx.w.seen(id),
        Who::Player => None,
    };
    if target_seen.is_some_and(|s| illager_spares(m.species(), s)) {
        return false;
    }
    // `TargetGoal.canContinueToUse` drops targets on the mob's own team.
    let own = cx.w.teams.of(Who::Mob(m.id));
    if own.is_some() && crate::scoreboard::teams_allied(own, cx.w.team_of(who)) {
        return false;
    }
    let Some(t) = cx.w.target_info(who) else {
        return false;
    };
    if !t.alive
        || !t.can_be_seen_as_enemy
        || (t.is_player && t.creative)
        || m.spares_target(cx.w, who)
    {
        return false;
    }
    let follow = m.attrs.follow_range * st.follow_scale;
    if m.distance_sqr(t.position) > follow * follow {
        return false;
    }
    if must_see {
        if m.sees(cx.w, who) {
            st.unseen = 0;
        } else {
            st.unseen += 1;
            if st.unseen > reduced(st.unseen_memory) {
                return false;
            }
        }
    }
    m.set_ai_target(cx.w, Some(who));
    true
}
impl Goal for NearestTarget {
    goal_clone!();
    fn name(&self) -> &'static str {
        self.label.unwrap_or("NearestTarget")
    }
    fn flags(&self) -> u8 {
        TARGET
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if let Some(f) = self.gate
            && !f(m, cx.w)
        {
            return false;
        }
        if self.interval > 0 && m.random.next_int_bound(self.interval).unwrap_or(1) != 0 {
            return false;
        }
        // A player's selector is part of the targeting conditions, tested on
        // each player below.
        if let Some(f) = self.when
            && !matches!(self.prey, Prey::Player)
            && !f(m, cx.w)
        {
            return false;
        }
        let range = m.attrs.follow_range * self.target_goal.follow_scale;
        self.found = None;
        // NearestAttackableTargetGoal.findTarget: TargetingConditions.forCombat()
        // always checks the line of sight; mustSee and mustReach only matter
        // to TargetGoal.canContinueToUse and canAttack.
        match &self.prey {
            Prey::Player => {
                // `getNearestPlayer(targetConditions, mob, x, eyeY, z)`: every
                // player of the level, each tested with the goal's selector.
                let from = Vec3::new(m.position.x, m.eye_y(), m.position.z);
                let when = self.when;
                if let Some(key) = cx.w.nearest_player_to_select(m, from, |m, w| {
                    m.can_target_player(w, range, true) && when.is_none_or(|f| f(m, w))
                }) {
                    cx.w.see_player(m, key, 0, cx.events);
                    self.found = Some(Who::Player);
                }
            }
            prey => {
                let pos = Vec3::new(m.position.x, m.eye_y(), m.position.z);
                let id = m.id;
                let attacker = m.species();
                let attacker_is_illager = matches!(
                    attacker,
                    Species::Pillager | Species::Vindicator | Species::Evoker | Species::Illusioner
                );
                let area = self.area.map(|f| f(m, range));
                let w = cx.w;
                let own = w.teams.of(Who::Mob(id));
                let attacker_is_illager_friend =
                    w.entity_type_is("minecraft:illager_friends", &m.kind.id);
                let accepts = move |s: &Seen| {
                    s.id != id
                        && s.targetable
                        // `LivingEntity.canBeSeenAsEnemy`.
                        && !s.invulnerable
                        && !s.playing_dead
                        && !illager_spares(attacker, s)
                        && !refuses_attack_type(attacker, s.species)
                        && area.is_none_or(|a| s.bounds.intersects(a))
                        && match prey {
                            Prey::Species(list) | Prey::PlayerOrSpecies(list) => {
                                list.contains(&s.species)
                            }
                            Prey::Filter(f) => f(s),
                            Prey::InLevel(f) => f(s, w),
                            Prey::Player => false,
                        }
                };
                let found = match prey {
                    Prey::Species(list) | Prey::PlayerOrSpecies(list) => {
                        w.nearest_species(pos, range, list, |s| {
                            let cpos = s.position;
                            accepts(s)
                                && m.distance_sqr(cpos) <= w.reach_sqr(s.id, m, range)
                                && !self.beyond_sqr.is_some_and(|d| m.distance_sqr(cpos) <= d)
                                && !target_is_ally(
                                    w,
                                    own,
                                    attacker_is_illager,
                                    attacker_is_illager_friend,
                                    w.teams.of(Who::Mob(s.id)),
                                    Some(s),
                                )
                                && m.sees(w, Who::Mob(s.id))
                        })
                    }
                    _ => w.nearest(pos, range, |s| {
                        let cpos = s.position;
                        accepts(s)
                            && m.distance_sqr(cpos) <= w.reach_sqr(s.id, m, range)
                            && !self.beyond_sqr.is_some_and(|d| m.distance_sqr(cpos) <= d)
                            && !target_is_ally(
                                w,
                                own,
                                attacker_is_illager,
                                attacker_is_illager_friend,
                                w.teams.of(Who::Mob(s.id)),
                                Some(s),
                            )
                            && m.sees(w, Who::Mob(s.id))
                    }),
                };
                let nearest = found.map(|s| {
                    self.found = Some(Who::Mob(s.id));
                    s.position.distance_squared(pos)
                });
                // `getNearestEntity` over one list of players and mobs: the
                // player wins only when it is nearer to the eyes than the
                // nearest mob that passed.
                if matches!(prey, Prey::PlayerOrSpecies(_))
                    && let Some(p) = cx.w.selected_player().map(|p| p.position)
                    && nearest.is_none_or(|d| p.distance_squared(pos) < d)
                    && !self.beyond_sqr.is_some_and(|d| m.distance_sqr(p) <= d)
                    && m.can_target_player(cx.w, range, true)
                {
                    self.found = Some(Who::Player);
                }
            }
        }
        self.found.is_some()
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        target_continue(&mut self.target_goal, self.must_see, m, cx)
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        m.set_ai_target(cx.w, self.found);
        self.target_goal.unseen = 0;
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        m.set_ai_target(cx.w, None);
    }
}
/// HurtByTargetGoal (optionally alerting others of the same species).
#[derive(Clone, Debug)]
pub struct HurtByTarget {
    pub alert: bool,
    /// Species that should not be alerted.
    pub alert_except: Vec<Species>,
    /// Attackers ignored (e.g. zombified piglins ignore other zombified piglins).
    pub ignore: Vec<Species>,
    /// `Bee.BeeHurtByOtherGoal`: kept only while angry, and alerting others
    /// only when the attacker is in sight.
    pub bee: bool,
    /// Whom `alertOther` calls: a filter on the mob (`PandaHurtByTargetGoal`
    /// calls aggressive pandas only).
    pub alert_if: Option<fn(&Seen) -> bool>,
    /// `PolarBear.PolarBearHurtByTargetGoal`: a hurt cub only calls the
    /// adult bears and drops the target itself.
    pub polar_bear: bool,
    timestamp: i32,
    st: TargetState,
}
impl HurtByTarget {
    pub fn new() -> Self {
        Self {
            alert: false,
            alert_except: vec![],
            ignore: vec![],
            bee: false,
            alert_if: None,
            polar_bear: false,
            timestamp: 0,
            st: TargetState {
                unseen_memory: 300,
                ..Default::default()
            },
        }
    }
    pub fn alert(mut self) -> Self {
        self.alert = true;
        self
    }
    pub fn ignoring(mut self, s: &[Species]) -> Self {
        self.ignore = s.to_vec();
        self
    }
    pub fn bee(mut self) -> Self {
        self.bee = true;
        self
    }
    pub fn alert_if(mut self, f: fn(&Seen) -> bool) -> Self {
        self.alert_if = Some(f);
        self
    }
    pub fn polar_bear(mut self) -> Self {
        self.polar_bear = true;
        self
    }
}
impl Default for HurtByTarget {
    fn default() -> Self {
        Self::new()
    }
}
impl HurtByTarget {
    /// The rest of `HurtByTargetGoal.canUse` for the attacker `by`.
    fn answers(&self, m: &mut Mob, w: &MobWorld, by: Who) -> bool {
        if let Who::Mob(id) = by
            && w.seen(id).is_some_and(|s| self.ignore.contains(&s.species))
        {
            return false;
        }
        let target_seen = match by {
            Who::Mob(id) => w.seen(id),
            Who::Player => None,
        };
        let attacker_is_illager = matches!(
            m.species(),
            Species::Pillager | Species::Vindicator | Species::Evoker | Species::Illusioner
        );
        let attacker_is_illager_friend = w.entity_type_is("minecraft:illager_friends", &m.kind.id);
        if target_is_ally(
            w,
            w.teams.of(Who::Mob(m.id)),
            attacker_is_illager,
            attacker_is_illager_friend,
            w.team_of(by),
            target_seen,
        ) {
            return false;
        }
        let Some(t) = w.target_info(by) else {
            return false;
        };
        t.alive
            && t.can_be_seen_as_enemy
            && !(t.is_player && t.creative)
            // HurtByTargetGoal.canUse ends with canAttack(lastHurtByMob).
            && !m.spares_target(w, by)
            // TargetGoal.canAttack: Mob.isWithinHome(target.blockPosition()).
            && m.within_home_at(t.position)
    }
}
impl Goal for HurtByTarget {
    goal_clone!();
    fn name(&self) -> &'static str {
        if self.bee {
            "BeeHurtByOtherGoal"
        } else if self.polar_bear {
            "PolarBearHurtByTargetGoal"
        } else {
            "HurtByTarget"
        }
    }
    fn flags(&self) -> u8 {
        TARGET
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let Some(by) = m.ai.last_hurt_by else {
            return false;
        };
        if m.ai.last_hurt_by_time == self.timestamp {
            return false;
        }
        // `HurtByTargetGoal.canUse`: with universal anger on, a player's hit
        // is left to the anger goals, never a direct retaliation.
        if by == Who::Player && cx.w.universal_anger {
            return false;
        }
        match by {
            Who::Mob(_) => self.answers(m, cx.w, by),
            Who::Player => {
                cx.w.attacking_player(m)
                    .is_some_and(|key| cx.w.as_player(m, key, |m, w| self.answers(m, w, by)))
            }
        }
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if self.bee && !super::super::bee::angry(m, cx.w) {
            return false;
        }
        target_continue(&mut self.st, true, m, cx)
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        if m.ai.last_hurt_by == Some(Who::Player)
            && let Some(key) = cx.w.attacking_player(m)
        {
            cx.w.turn_on_player(m, key, cx.events);
        }
        m.set_ai_target(cx.w, m.ai.last_hurt_by);
        self.timestamp = m.ai.last_hurt_by_time;
        self.st.unseen_memory = 300;
        self.st.unseen = 0;
        // PolarBearHurtByTargetGoal.start: a cub alerts the adults itself.
        let cub = self.polar_bear && m.is_baby();
        if (self.alert || cub)
            && let Some(by) = m.ai.target
        {
            let range = m.attrs.follow_range;
            let species = m.species();
            let id = m.id;
            let pos = m.position;
            // TamableAnimal: its owner (`getOwner`, none for a wild one) and
            // whether it is a pet at all.
            let tamable = m.is_tamable_animal();
            let owner = m.extra.tame.then_some(m.extra.owner).flatten();
            let player = cx.w.selected_player().map(|p| p.uuid);
            // `HurtByTargetGoal.alertOthers` treats each recipient as the
            // attacker and the original attacker as its target. Resolve the
            // target snapshot once before filtering recipients.
            let attacker_team = cx.w.team_of(by);
            let attacker_seen = match by {
                Who::Mob(id) => cx.w.seen(id),
                Who::Player => None,
            };
            let ids: Vec<u32> =
                cx.w.others
                    .iter()
                    .filter(|s| {
                        s.id != id
                            && s.alive
                            && s.species == species
                            && s.target.is_none()
                            && (s.position.x - pos.x).abs() <= range + 1.0
                            && (s.position.y - pos.y).abs() <= 11.0
                            && (s.position.z - pos.z).abs() <= range + 1.0
                    })
                    .filter(|s| !self.alert_except.contains(&s.species))
                    .filter(|s| self.alert_if.is_none_or(|f| f(s)))
                    // PolarBearHurtByTargetGoal.alertOther: adults only.
                    .filter(|s| !(self.polar_bear && s.baby))
                    .filter(|s| Who::Mob(s.id) != by)
                    // HurtByTargetGoal.alertOthers: a pet is only called by a
                    // pet with the same owner.
                    .filter(|s| !tamable || s.tame.then_some(s.owner).flatten() == owner)
                    // TamableAnimal.considersEntityAsAlly: a pet tamed by the
                    // player who hurt it is allied with them, so it is not called.
                    .filter(|s| {
                        !(tamable
                            && by == Who::Player
                            && s.tame
                            && s.owner.is_some()
                            && s.owner == player)
                    })
                    // `HurtByTargetGoal.alertOthers` skips recipients allied
                    // with the attacker, including scoreboard-team allies.
                    .filter(|s| {
                        !target_is_ally(
                            cx.w,
                            cx.w.teams.of(Who::Mob(s.id)),
                            matches!(
                                s.species,
                                Species::Pillager
                                    | Species::Vindicator
                                    | Species::Evoker
                                    | Species::Illusioner
                            ),
                            cx.w.entity_type_is("minecraft:illager_friends", &s.kind.id),
                            attacker_team,
                            attacker_seen,
                        )
                    })
                    .map(|s| s.id)
                    .collect();
            // Bee.BeeHurtByOtherGoal.alertOther: only with the attacker in sight.
            if self.bee && !ids.is_empty() && !m.sees(cx.w, by) {
                return;
            }
            for other in ids {
                // A target-change hook may have switched the selected player:
                // the alert carries the one this mob now targets.
                cx.events.push(cx.w.route_player_event(MobEvent::SetTarget {
                    mob: other,
                    target: by,
                    player: None,
                }));
            }
        }
        if cub {
            m.set_ai_target(cx.w, None);
        }
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        m.set_ai_target(cx.w, None);
    }
}

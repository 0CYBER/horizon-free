//! Foxes (`net.minecraft.world.entity.animal.fox.Fox`): the goal list, the
//! flags byte (sleeping, sitting, crouching, interested, pouncing,
//! faceplanted), stalking and pouncing, napping in the shade by day, seeking
//! shelter, perching, eating berries and the food held in the mouth: its whole
//! `Consumable.onConsume` (the item's effects, its sounds and the eat game
//! event), so a chorus fruit teleports it and a golden apple feeds it, and
//! defending trusted entities from whoever hurt them.
//! The goal that walks to a dropped item is here; the game side takes the
//! items (`Fox.pickUpItem`, `game/mobs/foxes.rs`). A totem in the mouth is a
//! `death_protection` item like any other held one (`Mob::damage`).
use super::{
    Mob, MobEvent, MobWorld, Seen, Species, Who,
    goals::{
        Avoid, AvoidEntity, Breed, ClimbOnTopOfPowderSnow, Cx, Float, FollowParent, Goal, JUMP,
        LOOK, LeapAtTarget, LookAtPlayer, MOVE, MeleeAttack, MoveToBlock, NearestTarget, Panic,
        Prey, Stroll, TARGET, TargetState, goal_clone, hide_pos, reduced, target_continue,
        within_home,
    },
    living::wrap,
    raider::heightmap_pos,
    riders,
    villager_brain::{closer_to_center, sections_to_village, village_sections},
};
use horizon_core::position::BlockPos;
use horizon_core::{
    geometry::{Axis, Vec3},
    jmath,
    random::{LegacyRandom, RandomSource},
};
use horizon_items::items::ConsumeEffect;
use horizon_world::consumable::EmissionWorld;
use horizon_world::registry::BlockStateId;
use horizon_world::teleport_consume::TeleportConsumeWorld;
use std::convert::Infallible;

// Fox.DATA_FLAGS_ID, kept in `extra.ints[0]` (and sent to clients as is).
pub const SITTING: i32 = 1;
pub const CROUCHING: i32 = 4;
pub const INTERESTED: i32 = 8;
pub const POUNCING: i32 = 16;
pub const SLEEPING: i32 = 32;
pub const FACEPLANTED: i32 = 64;
pub const DEFENDING: i32 = 128;
/// `Fox.ticksSinceEaten`.
pub(crate) const TICKS_SINCE_EATEN: usize = 1;
/// `Fox.interestedAngle` and `crouchAmount` in `anim.v`, the previous tick's
/// values in `anim.vo`.
const INTERESTED_ANGLE: usize = 0;
const CROUCH_AMOUNT: usize = 1;
/// `Fox.MAX_CROUCH_AMOUNT`.
const MAX_CROUCH_AMOUNT: f32 = 5.0;

pub fn flag(m: &Mob, f: i32) -> bool {
    m.extra.ints[0] & f != 0
}
/// `Fox.getAmbientSound` for a fox awake: when it isn't bright outside, one
/// time in ten, the screech if no non-spectator player's box is within 16
/// blocks of the fox's; otherwise the ambient sound.
pub fn awake_ambient(m: &mut Mob, w: &MobWorld) -> &'static str {
    // Level.isBrightOutside: the End has a fixed time, so never there.
    let bright = w.daylight && !w.dimension_type.has_fixed_time;
    if !bright && m.random.next_float() < 0.1 {
        let around = m.bounds().inflate(Vec3::new(16.0, 16.0, 16.0));
        let player_near = w
            .selected_player()
            .is_some_and(|p| !p.spectator && p.bounds.intersects(around));
        if !player_near {
            return SCREECH;
        }
    }
    "entity.fox.ambient"
}
/// `SoundEvents.FOX_SCREECH`.
pub const SCREECH: &str = "entity.fox.screech";
pub(super) fn set_flag(m: &mut Mob, f: i32, on: bool) {
    if on {
        m.extra.ints[0] |= f;
    } else {
        m.extra.ints[0] &= !f;
    }
}
/// `Fox.clearStates`.
fn clear_states(m: &mut Mob) {
    m.extra.ints[0] = 0;
}
/// `Fox.getTrustedEntities`: the UUIDs a fox trusts, `DATA_TRUSTED_ID_0`
/// first.
pub fn trusted_entities(m: &Mob) -> impl Iterator<Item = [i32; 4]> + '_ {
    m.extra.trusted.iter().flatten().copied()
}
/// `Fox.addTrustedEntity`: the first free slot, and once both are taken a new
/// one replaces the second.
pub fn add_trusted_entity(m: &mut Mob, uuid: [i32; 4]) {
    let slot = usize::from(m.extra.trusted[0].is_some());
    m.extra.trusted[slot] = Some(uuid);
}
/// `Fox.clearTrusted`: forget everyone.
pub fn clear_trusted(m: &mut Mob) {
    m.extra.trusted = [None; 2];
}
/// `Fox.trusts`: the UUID is one of the trusted.
pub fn trusts(m: &Mob, uuid: [i32; 4]) -> bool {
    trusted_entities(m).any(|trusted| trusted == uuid)
}
/// The trust of a fox's breeding (`Fox.FoxBreedGoal.breed`): the baby trusts
/// the player who fed this fox into love and, when it is another player, the
/// one who fed its partner.
pub fn trust_breeders(
    baby: &mut Mob,
    love_cause: Option<[i32; 4]>,
    partner_love_cause: Option<[i32; 4]>,
) {
    if let Some(cause) = love_cause {
        add_trusted_entity(baby, cause);
    }
    if let Some(cause) = partner_love_cause
        && partner_love_cause != love_cause
    {
        add_trusted_entity(baby, cause);
    }
}
/// `Fox.canMove`, which `FoxMoveControl` waits for.
pub fn can_move(m: &Mob) -> bool {
    !flag(m, SLEEPING | SITTING | FACEPLANTED)
}
/// `EntityReference.getEntity`: the entity a trusted UUID names, in the level.
fn trusted_who(w: &MobWorld, uuid: [i32; 4]) -> Option<Who> {
    if w.selected_player().is_some_and(|p| p.uuid == uuid) {
        Some(Who::Player)
    } else {
        w.who_by_uuid(uuid)
    }
}
/// `LivingEntity.getLastHurtByMob` of a trusted entity and its timestamp (0
/// when nothing hurt it).
fn hurt_by(w: &MobWorld, who: Who) -> (Option<Who>, i64) {
    match who {
        // `PlayerView.hurt_by` keeps the 100 ticks `LivingEntity.tick` keeps it.
        // The player `trusted_who` and `can_defend` read.
        Who::Player => w
            .selected_player()
            .and_then(|p| p.hurt_by)
            .map_or((None, 0), |(by, at)| (Some(by.who()), at)),
        Who::Mob(id) => w
            .seen(id)
            .and_then(|s| s.hurt_by)
            .map_or((None, 0), |(by, at)| (Some(by), i64::from(at))),
    }
}
/// `TargetGoal.canAttack` for the entity that hurt a trusted one:
/// `TargetingConditions.forCombat().range(followRange)` with the goal's
/// selector (`TRUSTED_TARGET_SELECTOR`, and not a trusted entity itself).
fn can_defend(m: &mut Mob, w: &MobWorld, who: Who) -> bool {
    let Some(t) = w.target_info(who) else {
        return false;
    };
    let range = m.attrs.follow_range;
    let trusted = who == Who::Player && w.selected_player().is_some_and(|p| trusts(m, p.uuid));
    // `TargetingConditions.test` for combat: never an ally of the fox
    // (`isAlliedTo`, the teams), and the range is scaled by the target's
    // visibility (`testInvisible`), floored at 2 blocks.
    let in_range = match who {
        Who::Player => {
            let Some(p) = w.selected_player() else {
                return false;
            };
            let visibility = w.player_visibility(p, m.id, p.visibility_percent(m.species()));
            let scaled = (range * visibility).max(2.0);
            m.distance_sqr(t.position) <= scaled * scaled
        }
        Who::Mob(id) => m.distance_sqr(t.position) <= w.reach_sqr(id, m, range),
    };
    t.alive
        && t.can_be_seen_as_enemy
        && !(t.is_player && t.creative)
        && !trusted
        && !crate::scoreboard::teams_allied(w.teams.of(Who::Mob(m.id)), w.teams.of(who))
        && !m.spares_target(w, who)
        && m.ai
            .home
            .is_none_or(|(c, r)| within_home(c, r, block_pos(t.position)))
        && in_range
        && m.sees(w, who)
}

/// `Fox.DefendTrustedTargetGoal`: take as target whoever last hurt a trusted
/// entity, growling and raising `DEFENDING` while the goal runs.
#[derive(Clone, Debug, Default)]
struct DefendTrusted {
    /// `trustedLastHurtBy`: the attacker `start` targets.
    attacker: Option<Who>,
    /// `timestamp`: the trusted entity's hurt timestamp last defended.
    timestamp: i64,
    /// The timestamp `canUse` read, which `start` stores in the same tick.
    hurt_at: i64,
    /// `TargetGoal`'s caches; the goal never needs sight (`mustSee` false).
    st: TargetState,
}
impl Goal for DefendTrusted {
    goal_clone!();
    fn name(&self) -> &'static str {
        "DefendTrustedTargetGoal"
    }
    fn flags(&self) -> u8 {
        TARGET
    }
    /// `DefendTrustedTargetGoal.canUse`: the first trusted entity the level
    /// still knows decides, as vanilla returns from inside its loop, and only
    /// a new hurt of it starts the goal.
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        // `NearestAttackableTargetGoal`'s random interval.
        if m.random.next_int_bound(reduced(10)).unwrap_or(1) != 0 {
            return false;
        }
        // `getTrustedEntities`: `DATA_TRUSTED_ID_0` first, then the second.
        for uuid in m.extra.trusted.into_iter().flatten() {
            let Some(trusted) = trusted_who(cx.w, uuid) else {
                continue;
            };
            let (by, at) = hurt_by(cx.w, trusted);
            self.attacker = by;
            self.hurt_at = at;
            return at != self.timestamp && by.is_some_and(|b| can_defend(m, cx.w, b));
        }
        false
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        // `TargetGoal.canContinueToUse`.
        target_continue(&mut self.st, false, m, cx)
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        m.set_ai_target(cx.w, self.attacker);
        self.timestamp = self.hurt_at;
        // `Entity.playSound(FOX_AGGRO, 1.0, 1.0)`: at its feet, unless silent.
        if !m.silent {
            let at = [m.position.x, m.position.y, m.position.z];
            cx.events
                .push(MobEvent::Sound("entity.fox.aggro", at, 1.0, 1.0));
        }
        set_flag(m, DEFENDING, true);
        set_flag(m, SLEEPING, false); // wakeUp
        // `TargetGoal.start`: the unseen and reach caches start over.
        self.st = TargetState::default();
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        m.set_ai_target(cx.w, None);
        self.attacker = None;
    }
}
/// `FoxLookControl.resetXRotOnTick`: stalking and pouncing keep their pitch.
pub fn resets_x_rot(m: &Mob) -> bool {
    !flag(m, POUNCING | CROUCHING | INTERESTED | FACEPLANTED)
}

/// `Fox.populateDefaultEquipmentSlots`: one fox in five holds an emerald, an
/// egg, rabbit feet or hide, wheat, leather or a feather in its mouth.
pub fn populate_default_equipment(m: &mut Mob, r: &mut impl RandomSource) {
    if r.next_float() < 0.2 {
        let odds = r.next_float();
        let held = if odds < 0.05 {
            "minecraft:emerald"
        } else if odds < 0.2 {
            "minecraft:egg"
        } else if odds < 0.4 {
            if r.next_boolean() {
                "minecraft:rabbit_foot"
            } else {
                "minecraft:rabbit_hide"
            }
        } else if odds < 0.6 {
            "minecraft:wheat"
        } else if odds < 0.8 {
            "minecraft:leather"
        } else {
            "minecraft:feather"
        };
        m.extra.set_main_hand(Some(held.into()));
    }
}
/// `Fox.registerGoals` and `setTargetGoals` (the targets wait for the variant:
/// red foxes prefer chickens and rabbits, snow foxes fish).
pub fn register(m: &mut Mob) {
    let countdown = m.random.next_int_bound(reduced(140)).unwrap_or(0);
    let g = &mut m.ai.goals;
    g.add(0, Wrap::new(Float).on_start(clear_states));
    g.add(0, ClimbOnTopOfPowderSnow);
    g.add(1, Faceplant { countdown: 0 });
    // FoxPanicGoal.shouldPanic: !isDefending() && super.shouldPanic().
    g.add(
        2,
        Wrap::new(Panic::new(2.2)).when(|m| !flag(m, DEFENDING), false),
    );
    g.add(3, Wrap::new(Breed::new(1.0)).on_start(clear_states));
    // AVOID_PLAYERS: not a sneaking player.
    g.add(
        4,
        AvoidEntity::new(Avoid::Player, 16.0, 1.6, 1.4)
            .player_when(|m, p| !p.sneaking && !p.spectator && !trusts(m, p.uuid)),
    );
    g.add(
        4,
        AvoidEntity::new(Avoid::Species(vec![Species::Wolf]), 8.0, 1.6, 1.4)
            .seen_when(|s| !s.tame)
            .when(|m| !flag(m, DEFENDING)),
    );
    g.add(
        4,
        AvoidEntity::new(Avoid::Species(vec![Species::PolarBear]), 8.0, 1.6, 1.4)
            .when(|m| !flag(m, DEFENDING)),
    );
    g.add(5, StalkPrey);
    g.add(6, Pounce);
    g.add(6, SeekShelter::new(1.25));
    g.add(
        7,
        Wrap::new(MeleeAttack::new(f64::from(1.2_f32), true).bite("entity.fox.bite"))
            .when(
                |m| !flag(m, SITTING | SLEEPING | CROUCHING | FACEPLANTED),
                false,
            )
            .on_start(|m| set_flag(m, INTERESTED, false)),
    );
    g.add(7, Sleep { countdown });
    g.add(8, Wrap::new(FollowParent::new(1.25)).on_start(clear_states));
    g.add(9, StrollThroughVillage::default());
    g.add(10, EatBerries::new());
    g.add(10, LeapAtTarget::new(0.4));
    g.add(11, Stroll::avoiding_water(1.0));
    g.add(11, SearchForItems);
    // FoxLookAtPlayerGoal: not with the nose in the snow or while stalking.
    g.add(
        12,
        Wrap::new(LookAtPlayer::new(24.0)).when(|m| !flag(m, FACEPLANTED | INTERESTED), true),
    );
    g.add(13, Perch::default());
    let red = |m: &Mob, _: &MobWorld| m.extra.variant == 0;
    let snow = |m: &Mob, _: &MobWorld| m.extra.variant != 0;
    let land = || NearestTarget::new(Prey::Filter(chicken_or_rabbit), false).interval(10);
    let turtle = || NearestTarget::new(Prey::Filter(baby_turtle_on_land), false).interval(10);
    let fish = || NearestTarget::new(Prey::Filter(schooling_fish), false).interval(20);
    let t = &mut m.ai.targets;
    // `setTargetGoals`: what last hurt a trusted entity, before the prey.
    t.add(3, DefendTrusted::default());
    t.add(4, land().gate(red));
    t.add(4, turtle().gate(red));
    t.add(6, fish().gate(red));
    t.add(4, fish().gate(snow));
    t.add(6, land().gate(snow));
    t.add(6, turtle().gate(snow));
}

fn chicken_or_rabbit(s: &Seen) -> bool {
    matches!(s.species, Species::Chicken | Species::Rabbit)
}
fn baby_turtle_on_land(s: &Seen) -> bool {
    s.species == Species::Turtle && s.baby && !s.in_water
}
fn schooling_fish(s: &Seen) -> bool {
    matches!(
        s.species,
        Species::Cod | Species::Salmon | Species::TropicalFish
    )
}

/// The part of `Fox.tick` a client runs too: the head tilt eases toward the
/// interested flag and the crouch builds up to 5 while crouching.
pub fn client_tick(m: &mut Mob) {
    let (interested, crouching) = (flag(m, INTERESTED), flag(m, CROUCHING));
    let v = &mut m.anim.v;
    m.anim.vo[INTERESTED_ANGLE] = v[INTERESTED_ANGLE];
    v[INTERESTED_ANGLE] += (if interested { 1.0 } else { 0.0 } - v[INTERESTED_ANGLE]) * 0.4;
    m.anim.vo[CROUCH_AMOUNT] = v[CROUCH_AMOUNT];
    v[CROUCH_AMOUNT] = if crouching {
        (v[CROUCH_AMOUNT] + 0.2).min(MAX_CROUCH_AMOUNT)
    } else {
        0.0
    };
}
/// `Fox.isFullyCrouched`.
fn fully_crouched(m: &Mob) -> bool {
    m.anim.v[CROUCH_AMOUNT] == MAX_CROUCH_AMOUNT
}

/// The mouth-item snapshot at `Fox.aiStep`'s consumption boundary.
/// It owns the full stack so a listener never observes a later hand value.
#[derive(Clone, Debug)]
pub struct Consumption {
    pub mob: u32,
    pub stack: horizon_items::items::ItemStack,
    pub from: Vec3,
    ticks_since_eaten: i32,
}
impl Consumption {
    fn same_item_use(&self, m: &Mob) -> bool {
        m.id == self.mob
            && m.alive()
            && !m.removed
            && m.extra.main_hand_stack() == Some(&self.stack)
            && m.extra.ints[TICKS_SINCE_EATEN] == self.ticks_since_eaten
    }
    /// Refuse an old decision after the actor, mouth, position or eating state changed.
    pub fn still_valid(&self, m: &Mob) -> bool {
        self.still_valid_at(m, self.from)
    }
    /// A successful earlier effect may move the actor; listener writes may not
    /// replace the mouth item, counter or pre-attempt position under a pending effect.
    pub fn still_valid_at(&self, m: &Mob, expected: Vec3) -> bool {
        self.same_item_use(m)
            && m.species() == Species::Fox
            && !m.no_ai
            && m.position == expected
            && m.ai.target.is_none()
            && m.on_ground
            && !flag(m, SLEEPING)
    }
    /// Finish the original item use after its own effects have moved the actor.
    /// Refuse a replaced mouth stack or actor instead of overwriting listener writes.
    pub fn finish(
        &self,
        m: &mut Mob,
        expected: Vec3,
        remainder: Option<std::sync::Arc<str>>,
    ) -> bool {
        if !self.same_item_use(m) || m.position != expected {
            return false;
        }
        if self.stack.count > 1 {
            let mut remaining = self.stack.clone();
            remaining.count -= 1;
            m.extra.set_main_hand_stack(Some(remaining));
            // LivingEntity.handleExtraItemsCreatedOnUse is empty for a fox:
            // an additional use remainder is discarded while food remains.
        } else {
            m.extra.set_main_hand(remainder);
        }
        m.extra.ints[TICKS_SINCE_EATEN] = 0;
        true
    }
}

/// Decide consumption after incrementing the fox's eat counter, before drawing
/// teleport candidates or replacing the mouth stack. No random values are drawn.
pub fn decide_consumption(m: &Mob, w: &MobWorld) -> Option<Consumption> {
    let stack = m.extra.main_hand_stack()?;
    if !m.alive()
        || m.removed
        || m.no_ai
        || m.species() != Species::Fox
        || m.extra.ints[TICKS_SINCE_EATEN] <= 600
        || !eats(w, stack)
        || m.ai.target.is_some()
        || !m.on_ground
        || flag(m, SLEEPING)
    {
        return None;
    }
    Some(Consumption {
        mob: m.id,
        stack: stack.clone(),
        from: m.position,
        ticks_since_eaten: m.extra.ints[TICKS_SINCE_EATEN],
    })
}

/// Apply a still-current consumption decision using the existing effects and remainder.
/// The game can resume at the same boundary after giving its full host to a listener.
pub fn apply_consumption(
    decision: &Consumption,
    w: &MobWorld,
    m: &mut Mob,
    level: &mut crate::health::DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
) -> bool {
    if !decision.still_valid(m) {
        return false;
    }
    if !consume(w, m, level, events, &decision.stack) {
        return false;
    }
    let remainder = crate::item_sync::use_remainder(
        &decision.stack,
        w.items
            .and_then(|items| items.items.get(&decision.stack.item))
            .and_then(|info| info.use_remainder.clone()),
    )
    .map(Into::into);
    let position = m.position;
    decision.finish(m, position, remainder)
}

/// `Fox.tick` and `Fox.aiStep`: eating, and `SoundEvents.FOX_AGGRO`
/// (`Entity.playSound` at its feet) while the fox is defending. Only the
/// server broadcasts that sound.
pub fn ai_step(
    m: &mut Mob,
    w: &MobWorld,
    level: &mut crate::health::DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
) {
    if let Some(decision) = ai_step_until_consumption(m, w, events) {
        apply_consumption(&decision, w, m, level, events);
        before_living_ai_step(m, w);
    }
    finish_ai_step(m, w, events);
}

/// Run `Fox.aiStep` until its mouth item must be consumed. `Some` pauses before
/// effect RNG draws and remainder replacement; the owner applies consumption and
/// resumes `before_living_ai_step`. `None` means the pre-living step already ran.
#[inline]
pub fn ai_step_until_consumption(
    m: &mut Mob,
    w: &MobWorld,
    events: &mut Vec<MobEvent>,
) -> Option<Consumption> {
    if !m.alive() {
        return None;
    }
    m.extra.ints[TICKS_SINCE_EATEN] += 1;
    if let Some(stack) = m.extra.main_hand_stack()
        && eats(w, stack)
        && m.ai.target.is_none()
        && m.on_ground
        && !flag(m, SLEEPING)
    {
        let eaten = m.extra.ints[TICKS_SINCE_EATEN];
        if eaten > 600 {
            // ItemStack.finishUsingItem: the consumable's on-consumed effects
            // run (a chorus fruit teleports it), then a use remainder stays.
            if let Some(decision) = decide_consumption(m, w) {
                return Some(decision);
            }
        } else if eaten > 560 && m.random.next_float() < 0.1 {
            let at = [m.position.x, m.position.y, m.position.z];
            events.extend(m.play_sound("entity.fox.eat", 1.0, 1.0));
            // Fox.handleEntityEvent 45: the clients throw the crumbs of the food.
            events.push(MobEvent::EntityEvent {
                mob: m.id,
                event: 45,
                at,
            });
        }
    }
    before_living_ai_step(m, w);
    None
}

/// `Fox.aiStep` after eating, before `super.aiStep`: forget the absent target's
/// pose and suppress input when sleeping or immobile.
#[inline]
pub fn before_living_ai_step(m: &mut Mob, w: &MobWorld) {
    if !m.target_info(w).is_some_and(|t| t.alive) {
        set_flag(m, CROUCHING | INTERESTED, false);
    }
    pre_ai_step(m);
}

/// The fox's post-living tick: weather/sitting flags, growl and snow particles.
/// Eating and the living movement step have already finished.
#[inline]
pub fn finish_ai_step(m: &mut Mob, w: &MobWorld, events: &mut Vec<MobEvent>) {
    if m.no_ai {
        client_tick(m);
        return;
    }
    let in_water = m.fluids.in_water;
    if in_water || m.ai.target.is_some() || w.thundering {
        set_flag(m, SLEEPING, false);
    }
    if in_water || flag(m, SLEEPING) {
        set_flag(m, SITTING, false);
    }
    // `Fox.aiStep`, after the living step: one tick in twenty a defending fox
    // growls. `Entity.playSound` is positional and a silent fox stays quiet.
    if flag(m, DEFENDING) && m.random.next_float() < 0.05 && !m.silent {
        let at = [m.position.x, m.position.y, m.position.z];
        events.push(MobEvent::Sound("entity.fox.aggro", at, 1.0, 1.0));
    }
    // Faceplanted: crumbs of the snow now and then (level event 2001).
    if flag(m, FACEPLANTED) && m.random.next_float() < 0.2 {
        let at = [
            m.position.x.floor() as i32,
            m.position.y.floor() as i32,
            m.position.z.floor() as i32,
        ];
        events.push(MobEvent::LevelEvent {
            id: 2001,
            pos: at,
            data: w.world.block(at[0], at[1], at[2]).0 as i32,
        });
    }
    client_tick(m);
}
/// `Fox.aiStep` before the living step: a sleeping or immobile fox takes no input.
pub fn pre_ai_step(m: &mut Mob) {
    if flag(m, SLEEPING) || !m.alive() {
        m.ai.jumping = false;
        m.ai.xxa = 0.0;
        m.ai.zza = 0.0;
    }
}
/// `Fox.isConsumableFood`: the item has food and consumable components.
fn eats(w: &MobWorld, stack: &crate::items::ItemStack) -> bool {
    let info = w.items.and_then(|items| items.items.get(&stack.item));
    crate::item_sync::food(stack, info.and_then(|i| i.food)).is_some()
        && stack.consumable(info).is_some()
}

/// `Consumable.onConsume`'s `on_consume_effects` when a fox finishes an item
/// (`Item.finishUsingItem`): the teleport that a chorus fruit gives it.
fn consume(
    w: &MobWorld,
    m: &mut Mob,
    level: &mut crate::health::DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    stack: &horizon_items::items::ItemStack,
) -> bool {
    let Some(consumable) = w
        .items
        .and_then(|items| items.items.get(&stack.item))
        .and_then(|info| stack.consumable(Some(info)))
    else {
        return false;
    };
    consumed_before_effects(w, m, events, stack);
    for effect in &consumable.effects {
        if let ConsumeEffect::TeleportRandomly(teleport) = effect {
            let Ok(_) = teleport.apply(
                &mut Teleporter {
                    world: w,
                    mob: m,
                    events,
                },
                (),
            );
        } else if let ConsumeEffect::PlaySound(sound) = effect {
            // Level.playSound at the user's block position, not Entity.playSound:
            // no silence check or random pitch, and effects keep their list order.
            let block = BlockPos::containing(m.position);
            events.push(MobEvent::SoundId(
                sound.clone(),
                [block.x, block.y, block.z].map(|v| f64::from(v) + 0.5),
                1.0,
                1.0,
            ));
        } else {
            m.apply_consume_effect(level, effect);
        }
    }
    // `user.gameEvent(animation == DRINK ? GameEvent.DRINK : GameEvent.EAT)` at
    // its own position, itself the source.
    events.push(MobEvent::GameEvent {
        event: if consumable.animation == horizon_core::use_animation::UseAnimation::Drink {
            "minecraft:drink"
        } else {
            "minecraft:eat"
        },
        at: [m.position.x, m.position.y, m.position.z],
        source: m.id,
        state: BlockStateId(0),
    });
    true
}

/// Emit consumption crumbs and food sounds before any effect draws.
pub fn consumed_before_effects(
    w: &MobWorld,
    m: &mut Mob,
    events: &mut Vec<MobEvent>,
    stack: &crate::items::ItemStack,
) {
    let Some(consumable) = w
        .items
        .and_then(|items| items.items.get(&stack.item))
        .and_then(|info| stack.consumable(Some(info)))
    else {
        return;
    };
    let food = crate::item_sync::food(
        stack,
        w.items
            .and_then(|items| items.items.get(&stack.item))
            .and_then(|info| info.food),
    );
    let stack = stack.clone();
    // `emitParticlesAndSounds(random, user, stack, 16)`.
    let _ = consumable.emit(
        &mut Eater {
            m,
            events,
            consume_sound: None,
        },
        (),
        stack,
        16,
    );
    // `FoodProperties.onConsume`, the food component's `ConsumableListener`: the
    // consumable's sound again, at full volume. A fox is no player, so it eats
    // no food and does not burp; `Level.playSound` is no `Entity.playSound`, so
    // a silent fox's food is still heard.
    if food.is_some() {
        let pitch = m.random.triangle_float(1.0, 0.4);
        let at = [m.position.x, m.position.y, m.position.z];
        events.push(MobEvent::SoundId(consumable.sound.clone(), at, 1.0, pitch));
    }
}

/// A mob as `Consumable`'s user: its own random, and its own ears.
pub(super) struct Eater<'a> {
    pub m: &'a mut Mob,
    pub events: &'a mut Vec<MobEvent>,
    /// `OverrideConsumeSound.getConsumeSound`, for a mob that implements it
    /// (the wandering trader); `None` plays the consumable's own sound.
    pub consume_sound: Option<fn(&crate::items::ItemStack) -> String>,
}
impl EmissionWorld for Eater<'_> {
    type Error = Infallible;
    type Stack = crate::items::ItemStack;
    type Sound = String;
    type Random = ();
    type Source = LegacyRandom;
    fn random_source(&mut self, (): ()) -> &mut LegacyRandom {
        &mut self.m.random
    }
    /// `LivingEntity.spawnItemParticles` hands each of the 16 crumbs to
    /// `Level.addParticle`, which a server does nothing with: the four draws a
    /// crumb costs still come off the fox's random, as vanilla spends them.
    fn spawn_item_particles(
        &mut self,
        _: crate::items::ItemStack,
        count: i32,
    ) -> Result<(), Infallible> {
        let m = &mut *self.m;
        let (at, eye) = ([m.position.x, m.position.y, m.position.z], m.eye_y());
        let (pitch, yaw) = (m.head_pitch, m.yaw);
        crate::particles::item_use_particles(
            &mut m.random,
            pitch,
            yaw,
            at,
            eye,
            count.max(0) as u32,
            |_, _| {},
        );
        Ok(())
    }
    fn overrides_consume_sound(&self) -> bool {
        self.consume_sound.is_some()
    }
    fn consume_sound(&mut self, stack: crate::items::ItemStack) -> Result<String, Infallible> {
        let sound = self
            .consume_sound
            .expect("only a mob that overrides its consume sound is asked for it");
        Ok(sound(&stack))
    }
    /// `Entity.playSound`: at the mob's feet, and nothing from a silent mob.
    fn play_sound(&mut self, sound: String, volume: f32, pitch: f32) -> Result<(), Infallible> {
        if !self.m.silent {
            let at = [self.m.position.x, self.m.position.y, self.m.position.z];
            self.events
                .push(MobEvent::SoundId(sound, at, volume, pitch));
        }
        Ok(())
    }
}

/// Standalone AI uses the same candidate/effect algorithm and living landing
/// helper as Game's owning-host adapter. Native hooks belong to the Game pause;
/// this borrowed model never manufactures a narrower host for a callback.
struct Teleporter<'a, 'w> {
    world: &'a MobWorld<'w>,
    mob: &'a mut Mob,
    events: &'a mut Vec<MobEvent>,
}
impl TeleportConsumeWorld for Teleporter<'_, '_> {
    type Error = Infallible;
    type Level = ();
    type Random = ();
    type Source = LegacyRandom;
    fn position_field(&self) -> Vec3 {
        self.mob.position
    }
    fn get_random(&mut self) -> Result<(), Infallible> {
        Ok(())
    }
    fn random_source(&mut self, (): ()) -> &mut LegacyRandom {
        &mut self.mob.random
    }
    fn min_y(&mut self, (): ()) -> Result<i32, Infallible> {
        Ok(self.world.world.bottom_y())
    }
    fn logical_height(&mut self, (): ()) -> Result<i32, Infallible> {
        Ok(self.world.world.shape.logical_height)
    }
    fn is_passenger(&mut self) -> Result<bool, Infallible> {
        Ok(self.mob.extra.passenger)
    }
    fn stop_riding(&mut self) -> Result<(), Infallible> {
        riders::stop_riding(self.mob, None);
        Ok(())
    }
    fn position(&mut self) -> Result<Vec3, Infallible> {
        Ok(self.mob.position)
    }
    fn random_teleport(&mut self, target: Vec3) -> Result<bool, Infallible> {
        Ok(super::living::random_teleport(
            self.mob,
            self.world,
            target,
            Some("minecraft:consumable_does_not_teleport_to"),
            true,
            self.events,
        ))
    }
    fn teleport_event(&mut self, (): (), old: Vec3) -> Result<(), Infallible> {
        self.events.push(MobEvent::GameEvent {
            event: "minecraft:teleport",
            at: [old.x, old.y, old.z],
            source: self.mob.id,
            state: BlockStateId(0),
        });
        Ok(())
    }
    fn is_fox(&self) -> bool {
        true
    }
    fn teleport_sound(&mut self, (): (), at: Vec3, _: bool) -> Result<(), Infallible> {
        self.events.push(MobEvent::Sound(
            "entity.fox.teleport",
            [at.x, at.y, at.z],
            1.0,
            1.0,
        ));
        Ok(())
    }
    fn block_position(&mut self) -> Result<BlockPos, Infallible> {
        Ok(BlockPos::containing(self.mob.position))
    }
    fn directional_particles(
        &mut self,
        (): (),
        origin: BlockPos,
        offset: i32,
    ) -> Result<(), Infallible> {
        self.events.push(MobEvent::LevelEvent {
            id: 2017,
            pos: [origin.x, origin.y, origin.z],
            data: offset,
        });
        Ok(())
    }
    fn reset_fall_distance(&mut self) -> Result<(), Infallible> {
        self.mob.fall_distance = 0.0;
        Ok(())
    }
    fn reset_impulse(&mut self) -> Result<(), Infallible> {
        // Mob has no separate CurrentImpulseContext state.
        Ok(())
    }
}

/// `Fox.FoxBehaviorGoal.hasShelter`: out of the sky's sight and not a bad spot.
fn has_shelter(m: &Mob, w: &MobWorld) -> bool {
    let at = [
        m.position.x.floor() as i32,
        m.bounds().max(Axis::Y).floor() as i32,
        m.position.z.floor() as i32,
    ];
    !w.can_see_sky(at[0], at[1], at[2]) && m.walk_target_value(w, at) >= 0.0
}
/// `Fox.FoxBehaviorGoal.alertable`: someone within 12 blocks the fox would
/// keep watch over (`FoxAlertableEntitiesSelector`).
fn alertable(m: &Mob, w: &MobWorld) -> bool {
    let (from, id, y) = (m.position, m.id, m.position.y);
    let mob = w.any_nearby(from, 12.0, |s: &Seen| {
        s.id != id
            && (s.position.y - y).abs() <= 6.0
            && {
                // `TargetingConditions.testInvisible`: the range shrinks
                // with visibility, floor 2.
                let range = if s.has_effect("invisibility") {
                    2.0
                } else {
                    12.0
                };
                m.distance_sqr(s.position) <= range * range
            }
            && match s.species {
                Species::Fox => false,
                Species::Chicken | Species::Rabbit => true,
                Species::Wolf | Species::Cat | Species::Parrot | Species::Nautilus => !s.tame,
                _ => true,
            }
    });
    mob || w.selected_player().is_some_and(|p| {
        p.alive
            && !p.creative
            && !p.spectator
            && !p.hidden
            && !p.sneaking
            && (p.position.y - y).abs() <= 6.0
            && {
                let range = (12.0
                    * w.player_visibility(p, m.id, p.visibility_percent(m.species())))
                .max(2.0);
                m.distance_sqr(p.position) <= range * range
            }
    })
}

/// `Fox.SleepGoal`: nap in the shade by day when nothing is around.
#[derive(Clone, Debug)]
struct Sleep {
    countdown: i32,
}
impl Sleep {
    fn can_sleep(&mut self, m: &Mob, w: &MobWorld) -> bool {
        if self.countdown > 0 {
            self.countdown -= 1;
            return false;
        }
        let (x, y, z) = (
            m.position.x.floor() as i32,
            m.position.y.floor() as i32,
            m.position.z.floor() as i32,
        );
        // `Level.isBrightOutside`: never in a dimension with a fixed time
        // (the End).
        w.daylight
            && !w.dimension_type.has_fixed_time
            && has_shelter(m, w)
            && !alertable(m, w)
            && w.block_name(x, y, z) != "minecraft:powder_snow"
    }
}
impl Goal for Sleep {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | LOOK | JUMP
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        m.ai.xxa == 0.0
            && m.ai.yya == 0.0
            && m.ai.zza == 0.0
            && (self.can_sleep(m, cx.w) || flag(m, SLEEPING))
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.can_sleep(m, cx.w)
    }
    fn start(&mut self, m: &mut Mob, _: &mut Cx) {
        set_flag(m, SITTING | CROUCHING | INTERESTED, false);
        m.ai.jumping = false;
        set_flag(m, SLEEPING, true);
        m.nav_stop();
        let p = m.position;
        m.ai.mov.set_wanted(p.x, p.y, p.z, 0.0);
    }
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        self.countdown = m.random.next_int_bound(reduced(140)).unwrap_or(0);
        clear_states(m);
    }
}

/// `Fox.FoxStrollThroughVillageGoal` (`StrollThroughVillageGoal(fox, 200)`):
/// at night near a village, pick a spot toward its heart and walk 10 blocks
/// that way. The fox's `canFoxMove` comes after the base checks (and their
/// draws), and `start` clears its states.
#[derive(Clone, Debug, Default)]
struct StrollThroughVillage {
    /// `StrollThroughVillageGoal.wantedPos`.
    wanted: Option<[i32; 3]>,
}
/// `Fox.FoxStrollThroughVillageGoal.canFoxMove`.
fn can_fox_move(m: &Mob) -> bool {
    !flag(m, SLEEPING | SITTING | DEFENDING) && m.ai.target.is_none()
}
fn block_pos(p: Vec3) -> [i32; 3] {
    [p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32]
}
fn section_of(p: [i32; 3]) -> [i32; 3] {
    [p[0] >> 4, p[1] >> 4, p[2] >> 4]
}
impl Goal for StrollThroughVillage {
    goal_clone!();
    fn name(&self) -> &'static str {
        "FoxStrollThroughVillage"
    }
    fn flags(&self) -> u8 {
        MOVE
    }
    /// `StrollThroughVillageGoal.canUse`, then `canFoxMove`.
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let w = cx.w;
        if riders::mob_controlled(m, w) {
            return false;
        }
        // Level.isBrightOutside: never in a dimension with a fixed time
        // (the Nether, the End).
        if w.daylight && !w.dimension_type.has_fixed_time {
            return false;
        }
        if m.random.next_int_bound(reduced(200)).unwrap_or(1) != 0 {
            return false;
        }
        let villages = village_sections(m, w);
        // ServerLevel.isCloseToVillage(pos, 6).
        if sections_to_village(&villages, section_of(block_pos(m.position))) > 6 {
            return false;
        }
        let land = m.land_random_pos_scored(w, 15, 7, |p| {
            -f64::from(sections_to_village(&villages, section_of(p)))
        });
        self.wanted = land.map(|p| block_pos(Vec3::new(p[0], p[1], p[2])));
        self.wanted.is_some() && can_fox_move(m)
    }
    /// `StrollThroughVillageGoal.canContinueToUse`, then `canFoxMove`.
    fn can_continue(&mut self, m: &mut Mob, _cx: &mut Cx) -> bool {
        self.wanted.is_some()
            && !m.ai.nav.is_done()
            && m.ai.nav.target_pos == self.wanted
            && can_fox_move(m)
    }
    fn start(&mut self, m: &mut Mob, _cx: &mut Cx) {
        clear_states(m);
    }
    /// `StrollThroughVillageGoal.tick`: with the path done and the wanted
    /// spot past 10 blocks, a step of 10 toward a point 0.4 of the way back
    /// from it, on the `MOTION_BLOCKING_NO_LEAVES` surface; `moveRandomly`
    /// when there is no path there.
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let Some(wanted) = self.wanted else {
            return;
        };
        let w = cx.w;
        if !m.ai.nav.is_done() || closer_to_center(wanted, m.position, 10.0) {
            return;
        }
        // Vec3.atBottomCenterOf.
        let target = Vec3::new(
            f64::from(wanted[0]) + 0.5,
            f64::from(wanted[1]),
            f64::from(wanted[2]) + 0.5,
        );
        let at = m.position;
        let long_distance = at.subtract(target).scale(0.4).add_vector(target);
        let step = block_pos(
            long_distance
                .subtract(at)
                .normalize()
                .scale(10.0)
                .add_vector(at),
        );
        let to = heightmap_pos(w, step[0], step[2]);
        if !m.nav_move_to(w, to.map(f64::from), 1.0) {
            // moveRandomly.
            let x = -8 + m.random.next_int_bound(16).unwrap_or(0);
            let z = -8 + m.random.next_int_bound(16).unwrap_or(0);
            let p = block_pos(m.position);
            let to = heightmap_pos(w, p[0] + x, p[2] + z);
            m.nav_move_to(w, to.map(f64::from), 1.0);
        }
    }
}

/// A shared goal under the fox's own conditions and start-up: the extra
/// `canUse` of `FoxMeleeAttackGoal` and `FoxLookAtPlayerGoal` and the
/// `clearStates` or `setIsInterested(false)` its subclasses do in `start`.
#[derive(Clone, Debug)]
struct Wrap<G> {
    goal: G,
    when: Option<fn(&Mob) -> bool>,
    /// The condition also applies to `canContinueToUse`.
    both: bool,
    on_start: Option<fn(&mut Mob)>,
}
impl<G: Goal + Clone + 'static> Wrap<G> {
    fn new(goal: G) -> Self {
        Self {
            goal,
            when: None,
            both: false,
            on_start: None,
        }
    }
    fn when(mut self, f: fn(&Mob) -> bool, both: bool) -> Self {
        (self.when, self.both) = (Some(f), both);
        self
    }
    fn on_start(mut self, f: fn(&mut Mob)) -> Self {
        self.on_start = Some(f);
        self
    }
}
impl<G: Goal + Clone + 'static> Goal for Wrap<G> {
    goal_clone!();
    fn flags(&self) -> u8 {
        self.goal.flags()
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.when.is_none_or(|f| f(m)) && self.goal.can_use(m, cx)
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        (!self.both || self.when.is_none_or(|f| f(m))) && self.goal.can_continue(m, cx)
    }
    fn interruptable(&self) -> bool {
        self.goal.interruptable()
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        if let Some(f) = self.on_start {
            f(m);
        }
        self.goal.start(m, cx);
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.goal.stop(m, cx);
    }
    fn every_tick(&self) -> bool {
        self.goal.every_tick()
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.goal.tick(m, cx);
    }
    fn name(&self) -> &'static str {
        self.goal.name()
    }
}

/// `Fox.isPathClear`: six points along the way to the target, each with
/// nothing but replaceable blocks in the three above it.
fn path_clear(m: &Mob, w: &MobWorld, to: Vec3) -> bool {
    let (zdiff, xdiff) = (to.z - m.position.z, to.x - m.position.x);
    let slope = zdiff / xdiff;
    for i in 0..6 {
        let step = f64::from(i as f32 / 6.0);
        let z = if slope == 0.0 { 0.0 } else { zdiff * step };
        let x = if slope == 0.0 {
            xdiff * step
        } else {
            z / slope
        };
        for j in 1..4 {
            let at = [
                (m.position.x + x).floor() as i32,
                (m.position.y + f64::from(j)).floor() as i32,
                (m.position.z + z).floor() as i32,
            ];
            if !w.facts.get(w.world.block(at[0], at[1], at[2])).replaceable {
                return false;
            }
        }
    }
    true
}
fn signum(x: f64) -> f64 {
    if x > 0.0 {
        1.0
    } else if x < 0.0 {
        -1.0
    } else {
        0.0
    }
}

/// `Fox.FaceplantGoal`: stay put for 40 ticks with the nose in the snow.
#[derive(Clone, Debug)]
struct Faceplant {
    countdown: i32,
}
impl Goal for Faceplant {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | LOOK | JUMP
    }
    fn can_use(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        flag(m, FACEPLANTED)
    }
    fn can_continue(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        flag(m, FACEPLANTED) && self.countdown > 0
    }
    fn start(&mut self, _: &mut Mob, _: &mut Cx) {
        self.countdown = reduced(40);
    }
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        set_flag(m, FACEPLANTED, false);
    }
    fn tick(&mut self, _: &mut Mob, _: &mut Cx) {
        self.countdown -= 1;
    }
}

/// `Fox.StalkPreyGoal`: creep up on a chicken or rabbit more than 6 blocks
/// away, then crouch and keep still once it is within 6.
#[derive(Clone, Debug)]
struct StalkPrey;
impl StalkPrey {
    fn look(m: &mut Mob, eye: [f64; 3]) {
        let (y, x) = (m.kind.max_head_y_rot, m.kind.max_head_x_rot);
        m.look_at_speed(eye, y, x);
    }
}
impl Goal for StalkPrey {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | LOOK
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if flag(m, SLEEPING) {
            return false;
        }
        let Some(t) = m.target_info(cx.w) else {
            return false;
        };
        let stalkable = match m.ai.target {
            Some(super::Who::Mob(id)) => {
                cx.w.seen(id)
                    .is_some_and(|s| matches!(s.species, Species::Chicken | Species::Rabbit))
            }
            _ => false,
        };
        t.alive
            && stalkable
            && m.distance_sqr(t.position) > 36.0
            && !flag(m, CROUCHING | INTERESTED)
            && !m.ai.jumping
    }
    fn start(&mut self, m: &mut Mob, _: &mut Cx) {
        set_flag(m, SITTING | FACEPLANTED, false);
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        match m.target_info(cx.w) {
            Some(t) if path_clear(m, cx.w, t.position) => {
                set_flag(m, INTERESTED | CROUCHING, true);
                m.nav_stop();
                Self::look(m, [t.position.x, t.eye_y, t.position.z]);
            }
            _ => set_flag(m, INTERESTED | CROUCHING, false),
        }
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let Some(t) = m.target_info(cx.w) else { return };
        Self::look(m, [t.position.x, t.eye_y, t.position.z]);
        if m.distance_sqr(t.position) <= 36.0 {
            set_flag(m, INTERESTED | CROUCHING, true);
            m.nav_stop();
        } else {
            let at = [t.position.x, t.position.y, t.position.z];
            m.nav_move_to_entity(cx.w, at, 0, 1.5);
        }
    }
}

/// `Fox.FoxPounceGoal`: once fully crouched with a clear path, leap at the
/// target, tilt with the flight and bite when within 2 blocks, or end up with
/// the nose in snow.
#[derive(Clone, Debug)]
struct Pounce;
impl Goal for Pounce {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | JUMP
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if !fully_crouched(m) {
            return false;
        }
        let Some(t) = m.target_info(cx.w).filter(|t| t.alive) else {
            return false;
        };
        let clear = path_clear(m, cx.w, t.position);
        if !clear {
            set_flag(m, CROUCHING | INTERESTED, false);
        }
        clear
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if !m.target_info(cx.w).is_some_and(|t| t.alive) {
            return false;
        }
        let yd = m.velocity.y;
        (yd * yd >= f64::from(0.05f32) || m.head_pitch.abs() >= 15.0 || !m.on_ground)
            && !flag(m, FACEPLANTED)
    }
    fn interruptable(&self) -> bool {
        false
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        m.ai.jumping = true;
        set_flag(m, POUNCING, true);
        set_flag(m, INTERESTED, false);
        if let Some(t) = m.target_info(cx.w) {
            m.look_at_speed([t.position.x, t.eye_y, t.position.z], 60.0, 30.0);
            let u = m.position.vector_to(t.position).normalize();
            m.velocity = m.velocity.add_vector(Vec3::new(u.x * 0.8, 0.9, u.z * 0.8));
        }
        m.nav_stop();
    }
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        set_flag(m, CROUCHING | INTERESTED | POUNCING, false);
        m.anim.v[CROUCH_AMOUNT] = 0.0;
        m.anim.vo[CROUCH_AMOUNT] = 0.0;
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let target = m.target_info(cx.w);
        if let Some(t) = &target {
            m.look_at_speed([t.position.x, t.eye_y, t.position.z], 60.0, 30.0);
        }
        if !flag(m, FACEPLANTED) {
            let v = m.velocity;
            if v.y * v.y < f64::from(0.03f32) && m.head_pitch != 0.0 {
                m.head_pitch += 0.2 * wrap(-m.head_pitch);
            } else {
                let horizontal = v.horizontal_distance();
                let bias = if m.ai.jumping && v.y > 0.0 { 6.5 } else { 1.0 };
                let y = v.y * bias;
                let len = (horizontal * horizontal + y * y).sqrt();
                if len > f64::from(1.0e-5f32) {
                    let pitch = signum(-y)
                        * jmath::acos(horizontal / len)
                        * f64::from(horizon_core::geometry::trig::RAD_TO_DEG);
                    m.head_pitch = (pitch as f32 % 360.0).clamp(-90.0, 90.0);
                }
            }
        }
        if let (Some(t), Some(who)) = (&target, m.ai.target)
            && m.distance_sqr(t.position) <= 4.0
        {
            super::ai::do_hurt_target(m, who, cx);
        } else if m.head_pitch > 0.0
            && m.on_ground
            && m.velocity.y as f32 != 0.0
            && cx.w.block_name(
                m.position.x.floor() as i32,
                m.position.y.floor() as i32,
                m.position.z.floor() as i32,
            ) == "minecraft:snow"
        {
            m.head_pitch = 60.0;
            m.set_ai_target(cx.w, None);
            set_flag(m, FACEPLANTED, true);
        }
    }
}

/// `Fox.SeekShelterGoal`: by day, or in a thunderstorm, leave open sky for
/// somewhere the sky does not see; a fox standing in a village stays put.
#[derive(Clone, Debug)]
struct SeekShelter {
    speed: f64,
    interval: i32,
    wanted: [f64; 3],
}
impl SeekShelter {
    fn new(speed: f64) -> Self {
        Self {
            speed,
            interval: reduced(100),
            wanted: [0.0; 3],
        }
    }
    fn set_wanted_pos(&mut self, m: &mut Mob, w: &MobWorld) -> bool {
        hide_pos(m, w).is_some_and(|at| {
            self.wanted = at;
            true
        })
    }
}
impl Goal for SeekShelter {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if flag(m, SLEEPING) || m.ai.target.is_some() {
            return false;
        }
        let at = [
            m.position.x.floor() as i32,
            m.position.y.floor() as i32,
            m.position.z.floor() as i32,
        ];
        let sees_sky = cx.w.can_see_sky(at[0], at[1], at[2]);
        if cx.w.thundering && sees_sky {
            self.set_wanted_pos(m, cx.w)
        } else if self.interval > 0 {
            self.interval -= 1;
            false
        } else {
            self.interval = 100;
            // `ServerLevel.isVillage(pos)`: a section of a village POI or its
            // neighbour's, where the fox keeps strolling in the sun. The
            // daylight test is `Level.isBrightOutside`: never in a dimension
            // with a fixed time (the End).
            cx.w.daylight
                && !cx.w.dimension_type.has_fixed_time
                && sees_sky
                && sections_to_village(&village_sections(m, cx.w), section_of(at)) > 1
                && self.set_wanted_pos(m, cx.w)
        }
    }
    fn can_continue(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        !m.ai.nav.is_done()
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        clear_states(m);
        m.nav_move_to(cx.w, self.wanted, self.speed);
    }
}

/// `Fox.PerchAndSearchGoal`: now and then sit down and look around two to
/// four times when nothing is going on.
#[derive(Clone, Debug, Default)]
struct Perch {
    rel: [f64; 2],
    look_time: i32,
    looks_remaining: i32,
}
impl Perch {
    fn reset_look(&mut self, m: &mut Mob) {
        let angle = std::f64::consts::TAU * m.random.next_double();
        self.rel = [angle.cos(), angle.sin()];
        self.look_time = reduced(80 + m.random.next_int_bound(20).unwrap_or(0));
    }
}
impl Goal for Perch {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | LOOK
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        m.ai.last_hurt_by.is_none()
            && m.random.next_float() < 0.02
            && !flag(m, SLEEPING)
            && m.ai.target.is_none()
            && m.ai.nav.is_done()
            && !alertable(m, cx.w)
            && !flag(m, POUNCING | CROUCHING)
    }
    fn can_continue(&mut self, _: &mut Mob, _: &mut Cx) -> bool {
        self.looks_remaining > 0
    }
    fn start(&mut self, m: &mut Mob, _: &mut Cx) {
        self.reset_look(m);
        self.looks_remaining = 2 + m.random.next_int_bound(3).unwrap_or(0);
        set_flag(m, SITTING, true);
        m.nav_stop();
    }
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        set_flag(m, SITTING, false);
    }
    fn tick(&mut self, m: &mut Mob, _: &mut Cx) {
        self.look_time -= 1;
        if self.look_time <= 0 {
            self.looks_remaining -= 1;
            self.reset_look(m);
        }
        let at = [
            m.position.x + self.rel[0],
            m.eye_y(),
            m.position.z + self.rel[1],
        ];
        let (y, x) = (m.kind.max_head_y_rot, m.kind.max_head_x_rot);
        m.look_at_speed(at, y, x);
    }
}

/// `BlockState` with one property changed.
fn with_prop(w: &MobWorld, p: [i32; 3], key: &str, value: &str) -> Option<BlockStateId> {
    let mut s = w.registry.state(w.world.block(p[0], p[1], p[2]))?.clone();
    s.properties.insert(key.into(), value.into());
    w.registry.id(&s)
}
/// `FoxEatBerriesGoal.isValidTarget`: a ripe sweet berry bush or glow berries.
fn has_berries(w: &MobWorld, p: [i32; 3]) -> bool {
    match w.block_name(p[0], p[1], p[2]) {
        "minecraft:sweet_berry_bush" => w
            .prop(p[0], p[1], p[2], "age")
            .and_then(|a| a.parse::<i32>().ok())
            .is_some_and(|a| a >= 2),
        "minecraft:cave_vines" | "minecraft:cave_vines_plant" => {
            w.prop(p[0], p[1], p[2], "berries") == Some("true")
        }
        _ => false,
    }
}

/// `Fox.FoxEatBerriesGoal`: walk to a ripe berry bush and pick it after 40 ticks.
#[derive(Clone, Debug)]
struct EatBerries {
    block: MoveToBlock,
    waited: i32,
}
impl EatBerries {
    fn new() -> Self {
        Self {
            block: MoveToBlock::new(f64::from(1.2_f32), 12, 1),
            waited: 0,
        }
    }
    fn pick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let p = self.block.block;
        let at = [
            f64::from(p[0]) + 0.5,
            f64::from(p[1]) + 0.5,
            f64::from(p[2]) + 0.5,
        ];
        if cx.w.block_name(p[0], p[1], p[2]) == "minecraft:sweet_berry_bush" {
            let age: i32 =
                cx.w.prop(p[0], p[1], p[2], "age")
                    .and_then(|a| a.parse().ok())
                    .unwrap_or(0);
            let mut count = 1 + m.random.next_int_bound(2).unwrap_or(0) + i32::from(age == 3);
            if m.extra.main_hand_id().is_none() {
                m.extra
                    .set_main_hand(Some("minecraft:sweet_berries".into()));
                count -= 1;
            }
            if count > 0 {
                cx.events.push(MobEvent::DropItem {
                    mob: m.id,
                    item: "minecraft:sweet_berries".into(),
                    count: count as u32,
                    at,
                });
            }
            if let Some(state) = with_prop(cx.w, p, "age", "1") {
                cx.events.push(MobEvent::SetBlock { pos: p, state });
            }
            // `Fox.this.playSound(SWEET_BERRY_BUSH_PICK_BERRIES, 1, 1)`: a
            // silent fox picks quietly.
            if !m.silent {
                cx.events.push(MobEvent::Sound(
                    "block.sweet_berry_bush.pick_berries",
                    at,
                    1.0,
                    1.0,
                ));
            }
        } else {
            // CaveVines.use: one glow berry, the vine goes back to bare.
            cx.events.push(MobEvent::DropItem {
                mob: m.id,
                item: "minecraft:glow_berries".into(),
                count: 1,
                at,
            });
            if let Some(state) = with_prop(cx.w, p, "berries", "false") {
                cx.events.push(MobEvent::SetBlock { pos: p, state });
            }
            let pitch = 0.8 + m.random.next_float() * 0.4;
            cx.events.push(MobEvent::Sound(
                "block.cave_vines.pick_berries",
                at,
                1.0,
                pitch,
            ));
        }
    }
}
impl Goal for EatBerries {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | JUMP
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if flag(m, SLEEPING) {
            return false;
        }
        // MoveToBlockGoal.canUse draws the next delay only once the last one
        // has run out.
        if self.block.next_start > 0 {
            self.block.next_start -= 1;
            return false;
        }
        let next = reduced(200 + m.random.next_int_bound(200).unwrap_or(0));
        self.block.can_use(m, cx.w, next, has_berries)
    }
    fn can_continue(&mut self, _: &mut Mob, cx: &mut Cx) -> bool {
        self.block.can_continue(cx.w, has_berries)
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.waited = 0;
        set_flag(m, SITTING, false);
        self.block.start(m, cx.w);
    }
    fn every_tick(&self) -> bool {
        true
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        if self.block.reached {
            if self.waited >= 40 {
                if cx.w.can_grief(m.id) {
                    self.pick(m, cx);
                }
            } else {
                self.waited += 1;
            }
        } else if m.random.next_float() < 0.05 && !m.silent {
            let at = [m.position.x, m.position.y, m.position.z];
            cx.events
                .push(MobEvent::Sound("entity.fox.sniff", at, 1.0, 1.0));
        }
        self.block.tick_within(m, cx.w, 2.0);
    }
}

/// `FoxRenderState` as the renderer reads it: the flags, `getHeadRollAngle`
/// and `getCrouchAmount` at the partial tick. `FoxModel.legMotionPos` gains
/// 0.67 a frame; this takes 60 frames a second.
pub fn pose(m: &Mob, partial: f32) -> super::body_anim::Fox {
    super::body_anim::Fox {
        crouching: flag(m, CROUCHING),
        sleeping: flag(m, SLEEPING),
        sitting: flag(m, SITTING),
        pouncing: flag(m, POUNCING),
        faceplanted: flag(m, FACEPLANTED),
        head_roll_angle: m.anim.lerp(INTERESTED_ANGLE, partial) * 0.11 * std::f32::consts::PI,
        crouch_amount: m.anim.lerp(CROUCH_AMOUNT, partial),
        leg_motion_pos: (m.age as f32 + partial) * 0.67 * 3.0,
    }
}

#[cfg(test)]
#[path = "fox_bite_tests.rs"]
mod fox_bite_tests;

#[cfg(test)]
mod trust_tests {
    use super::*;
    use crate::mobs::sensor_scan_tests::kind;

    fn fox() -> Mob {
        let mut kind = kind();
        let k = std::sync::Arc::make_mut(&mut kind);
        k.id = "minecraft:fox".into();
        k.species = Species::Fox;
        Mob::new(1, kind, Vec3::ZERO, 0.0)
    }

    /// `Fox.addTrustedEntity`: the first free slot, then the second, and a
    /// third player replaces the second (`DATA_TRUSTED_ID_0/1`).
    #[test]
    fn a_fox_trusts_two_players_and_the_third_replaces_the_second() {
        const A: [i32; 4] = [1, 2, 3, 4];
        const B: [i32; 4] = [5, 6, 7, 8];
        const C: [i32; 4] = [9, 10, 11, 12];
        let mut f = fox();
        assert!(!trusts(&f, A), "a fresh fox trusts nobody");
        add_trusted_entity(&mut f, A);
        add_trusted_entity(&mut f, B);
        assert!(trusts(&f, A) && trusts(&f, B));
        add_trusted_entity(&mut f, C);
        assert!(trusts(&f, A), "the first slot stays");
        assert!(!trusts(&f, B) && trusts(&f, C), "the second is replaced");
        assert_eq!(trusted_entities(&f).collect::<Vec<_>>(), vec![A, C]);
        clear_trusted(&mut f);
        assert_eq!(trusted_entities(&f).count(), 0);
        assert!(!trusts(&f, A));
    }
}

#[cfg(test)]
mod trust_breed_tests {
    use super::*;
    use crate::mobs::sensor_scan_tests::kind;

    fn fox() -> Mob {
        let mut kind = kind();
        let k = std::sync::Arc::make_mut(&mut kind);
        k.id = "minecraft:fox".into();
        k.species = Species::Fox;
        Mob::new(1, kind, Vec3::ZERO, 0.0)
    }

    /// `Fox.FoxBreedGoal.breed`: the baby trusts both players who fed the
    /// parents into love, and one of them only once when it is the same.
    #[test]
    fn a_baby_fox_trusts_both_players_who_fed_its_parents() {
        const A: [i32; 4] = [1, 2, 3, 4];
        const B: [i32; 4] = [5, 6, 7, 8];
        let mut baby = fox();
        trust_breeders(&mut baby, Some(A), Some(B));
        assert_eq!(trusted_entities(&baby).collect::<Vec<_>>(), vec![A, B]);
        let mut same = fox();
        trust_breeders(&mut same, Some(A), Some(A));
        assert_eq!(trusted_entities(&same).collect::<Vec<_>>(), vec![A]);
        let mut one = fox();
        trust_breeders(&mut one, Some(A), None);
        assert_eq!(trusted_entities(&one).collect::<Vec<_>>(), vec![A]);
        let mut none = fox();
        trust_breeders(&mut none, None, None);
        assert_eq!(trusted_entities(&none).count(), 0);
    }
}

/// Where the first item a fox may pick up lies within 8 blocks (`Fox.ALLOWED_ITEMS`:
/// no pickup delay, alive), found by the game each tick for `FoxSearchForItemsGoal`.
pub fn set_item_at(m: &mut Mob, at: Option<[f64; 3]>) {
    m.extra.point = at;
}
/// `Fox.canHoldItem`: an empty mouth, or food to swap for what is not food once it has
/// eaten at all. `food` says whether `item` and the held item are consumable food.
pub fn can_hold_item(m: &Mob, item_is_food: bool, held_is_food: bool) -> bool {
    m.extra.main_hand_id().is_none()
        || (m.extra.ints[TICKS_SINCE_EATEN] > 0 && item_is_food && !held_is_food)
}
/// `Fox.pickUpItem` after the swap: it has taken the item (`ticksSinceEaten = 0`).
pub fn took_item(m: &mut Mob) {
    m.extra.ints[TICKS_SINCE_EATEN] = 0;
}
/// `Fox.FoxSearchForItemsGoal`: walk to a dropped item while the mouth is empty.
#[derive(Clone, Debug)]
struct SearchForItems;
impl Goal for SearchForItems {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE
    }
    fn can_use(&mut self, m: &mut Mob, _cx: &mut Cx) -> bool {
        if m.extra.main_hand_id().is_some() {
            return false;
        }
        if m.ai.target.is_some() || m.ai.last_hurt_by.is_some() {
            return false;
        }
        if !can_move(m) {
            return false;
        }
        if m.random.next_int_bound(reduced(10)).unwrap_or(0) != 0 {
            return false;
        }
        m.extra.point.is_some() && m.extra.main_hand_id().is_none()
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        if let Some(at) = m.extra.point {
            m.nav_move_to_entity(cx.w, at, 0, f64::from(1.2_f32));
        }
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        if m.extra.main_hand_id().is_none()
            && let Some(at) = m.extra.point
        {
            m.nav_move_to_entity(cx.w, at, 0, f64::from(1.2_f32));
        }
    }
}

#[cfg(test)]
mod pickup_tests {
    use super::*;
    use crate::mobs::sensor_scan_tests::kind;

    fn fox() -> Mob {
        let mut kind = kind();
        let k = std::sync::Arc::make_mut(&mut kind);
        k.id = "minecraft:fox".into();
        k.species = Species::Fox;
        Mob::new(1, kind, Vec3::ZERO, 0.0)
    }

    #[test]
    #[ignore = "daily"]
    fn carry_crouch_advances_only_after_living_step() {
        assert!(crate::mobs::world::with_test_world(&[], |w, _| {
            let mut world = w.clone();
            world.player = Some(crate::mobs::world::test_player(Vec3::new(1.0, 0.0, 0.0)));
            let w = &world;
            let mut f = fox();
            f.ai.target = Some(crate::mobs::Who::Player);
            set_flag(&mut f, CROUCHING, true);
            let mut events = Vec::new();
            assert!(ai_step_until_consumption(&mut f, w, &mut events).is_none());
            assert_eq!(f.anim.v[CROUCH_AMOUNT], 0.0);
            finish_ai_step(&mut f, w, &mut events);
            assert_eq!(f.anim.v[CROUCH_AMOUNT], 0.2);
        }));
    }

    #[test]
    #[ignore = "daily"]
    fn carry_no_ai_keeps_sleeping_in_water_and_animates() {
        assert!(crate::mobs::world::with_test_world(&[], |w, _| {
            let mut f = fox();
            f.no_ai = true;
            f.fluids.in_water = true;
            set_flag(&mut f, SLEEPING | SITTING | CROUCHING | FACEPLANTED, true);
            let mut events = Vec::new();
            finish_ai_step(&mut f, w, &mut events);
            assert!(flag(&f, SLEEPING));
            assert!(flag(&f, SITTING));
            assert!(events.is_empty());
            assert_eq!(f.anim.v[CROUCH_AMOUNT], 0.2);
        }));
    }

    /// `Fox.canHoldItem`: an empty mouth takes anything; a full one only swaps its non-food
    /// for food, and only once the fox has had ticks since it last ate.
    #[test]
    fn a_fox_holds_what_its_mouth_has_room_for() {
        let mut f = fox();
        assert!(
            can_hold_item(&f, false, false),
            "an empty mouth takes any item"
        );
        f.extra.set_main_hand(Some("minecraft:stick".into()));
        f.extra.ints[TICKS_SINCE_EATEN] = 0;
        assert!(
            !can_hold_item(&f, true, false),
            "no food swap at 0 ticks since eating"
        );
        f.extra.ints[TICKS_SINCE_EATEN] = 1;
        assert!(can_hold_item(&f, true, false), "food replaces a stick");
        assert!(
            !can_hold_item(&f, false, false),
            "a stick does not replace a stick"
        );
        assert!(!can_hold_item(&f, true, true), "food does not replace food");
        took_item(&mut f);
        assert_eq!(
            f.extra.ints[TICKS_SINCE_EATEN], 0,
            "taking an item restarts the clock"
        );
    }
}

#[cfg(test)]
mod consume_tests {
    use super::*;
    use crate::mobs::world::with_built_test_world;

    #[test]
    #[ignore = "daily"]
    fn effective_components_admit_food_and_preserve_removed_consumables() {
        assert!(
            with_built_test_world(
                &[],
                |_, _| {},
                |w, types| {
                    let kind = std::sync::Arc::new(types.types["minecraft:fox"].clone());
                    let mut fox = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
                    fox.on_ground = true;
                    fox.extra.ints[TICKS_SINCE_EATEN] = 601;
                    for removed in ["!minecraft:food", "!minecraft:consumable"] {
                        let mut stack = crate::items::ItemStack::new("minecraft:golden_apple", 2);
                        stack.data_mut().set_other(
                            removed,
                            Some(horizon_core::nbt::Tag::Compound(Default::default())),
                        );
                        fox.extra.set_main_hand_stack(Some(stack.clone()));
                        assert!(decide_consumption(&fox, w).is_none(), "{removed}");
                        let mut events = Vec::new();
                        ai_step(
                            &mut fox,
                            w,
                            &mut crate::health::TestLevel::new(0).level(),
                            &mut events,
                        );
                        assert_eq!(fox.extra.main_hand_stack(), Some(&stack), "{removed}");
                        assert!(!events.iter().any(|event| matches!(
                            event,
                            MobEvent::GameEvent {
                                event: "minecraft:eat",
                                ..
                            }
                        )));
                    }
                    let mut stack = crate::items::ItemStack::new("minecraft:stone", 2);
                    stack.data_mut().set_other(
                        "minecraft:food",
                        Some(
                            horizon_core::nbt::parse_snbt("{nutrition:1,saturation:0.1f}")
                                .unwrap()
                                .0,
                        ),
                    );
                    stack.data_mut().set_other(
                        "minecraft:consumable",
                        Some(horizon_core::nbt::Tag::Compound(Default::default())),
                    );
                    fox.extra.set_main_hand_stack(Some(stack));
                    let decision = decide_consumption(&fox, w)
                        .expect("effective components make stone edible");
                    let mut events = Vec::new();
                    assert!(apply_consumption(
                        &decision,
                        w,
                        &mut fox,
                        &mut crate::health::TestLevel::new(0).level(),
                        &mut events
                    ));
                    assert_eq!(fox.extra.main_hand_stack().unwrap().count, 1);
                    assert!(events.iter().any(|event| matches!(
                        event,
                        MobEvent::GameEvent {
                            event: "minecraft:eat",
                            source: 1,
                            ..
                        }
                    )));
                    // A one-count food leaves the effective remainder, not its prototype's.
                    for (patch, expected) in [
                        (None, Some("minecraft:bowl")),
                        (Some("minecraft:use_remainder"), Some("minecraft:diamond")),
                        (Some("!minecraft:use_remainder"), None),
                    ] {
                        let mut stack = crate::items::ItemStack::new("minecraft:mushroom_stew", 1);
                        if let Some(component) = patch {
                            stack.data_mut().set_other(
                                component,
                                Some(
                                    horizon_core::nbt::parse_snbt(
                                        r#"{id:"minecraft:diamond",count:1}"#,
                                    )
                                    .unwrap()
                                    .0,
                                ),
                            );
                        }
                        fox.extra.set_main_hand_stack(Some(stack));
                        fox.extra.ints[TICKS_SINCE_EATEN] = 601;
                        let decision = decide_consumption(&fox, w).unwrap();
                        assert!(apply_consumption(
                            &decision,
                            w,
                            &mut fox,
                            &mut crate::health::TestLevel::new(0).level(),
                            &mut Vec::new()
                        ));
                        assert_eq!(
                            fox.extra.main_hand_id(),
                            expected,
                            "remainder patch: {patch:?}"
                        );
                    }
                },
            ),
            "vanilla data is missing"
        );
    }

    #[test]
    #[ignore = "daily"]
    fn explicit_consume_sounds_keep_effect_order_even_for_a_silent_fox() {
        assert!(
            with_built_test_world(
                &[],
                |_, _| {},
                |w, types| {
                    let kind = std::sync::Arc::new(types.types["minecraft:fox"].clone());
                    let mut fox = Mob::new(1, kind, Vec3::new(-1.2, 64.25, 3.75), 0.0);
                    fox.on_ground = true;
                    fox.silent = true;
                    fox.extra.ints[TICKS_SINCE_EATEN] = 601;
                    let mut stack = crate::items::ItemStack::new("minecraft:golden_apple", 1);
                    stack.data_mut().set_other("minecraft:consumable", Some(horizon_core::nbt::parse_snbt(r#"{has_consume_particles:0b,on_consume_effects:[{type:"minecraft:play_sound",sound:"horizon:first"},{type:"minecraft:play_sound",sound:"horizon:second"}]}"#).unwrap().0));
                    fox.extra.set_main_hand_stack(Some(stack));
                    let decision = decide_consumption(&fox, w).unwrap();
                    let mut events = Vec::new();
                    assert!(apply_consumption(
                        &decision,
                        w,
                        &mut fox,
                        &mut crate::health::TestLevel::new(0).level(),
                        &mut events
                    ));
                    let effects: Vec<_> = events
                        .iter()
                        .filter_map(|event| match event {
                            MobEvent::SoundId(sound, at, volume, pitch)
                                if sound.starts_with("horizon:") =>
                            {
                                Some((sound.as_str(), *at, *volume, *pitch))
                            }
                            _ => None,
                        })
                        .collect();
                    assert_eq!(
                        effects,
                        [
                            ("horizon:first", [-1.5, 64.5, 3.5], 1.0, 1.0),
                            ("horizon:second", [-1.5, 64.5, 3.5], 1.0, 1.0)
                        ]
                    );
                    assert!(matches!(
                        events.last(),
                        Some(MobEvent::GameEvent {
                            event: "minecraft:eat",
                            source: 1,
                            ..
                        })
                    ));
                    assert!(fox.extra.main_hand_stack().is_none());
                },
            ),
            "vanilla data is missing"
        );
    }

    /// `Item.finishUsingItem` → `Consumable.onConsume`: a fox that finishes a
    /// chorus fruit takes `TeleportRandomlyConsumeEffect`'s teleport, with its
    /// own sound and the portal trail (level event 2017).
    #[test]
    #[ignore = "daily"]
    fn a_chorus_fruit_carries_the_fox_to_free_ground() {
        let ran = with_built_test_world(
            &[],
            |world, registry| {
                for (cx, cz) in [
                    (-1, -1),
                    (-1, 0),
                    (-1, 1),
                    (0, -1),
                    (0, 0),
                    (0, 1),
                    (1, -1),
                    (1, 0),
                    (1, 1),
                ] {
                    world.chunks.insert(
                        (cx, cz),
                        std::sync::Arc::new(crate::chunk::Chunk::empty(cx, cz)),
                    );
                }
                let stone = registry.default_state("minecraft:stone").unwrap();
                for x in -16..32 {
                    for z in -16..32 {
                        world.set(x, 0, z, stone).unwrap();
                    }
                }
            },
            |w, types| {
                let kind = std::sync::Arc::new(types.types["minecraft:fox"].clone());
                let mut m = Mob::new(1, kind, Vec3::new(0.5, 1.0, 0.5), 0.0);
                m.on_ground = true;
                let velocity = Vec3::new(0.2, 0.0, -0.1);
                m.velocity = velocity;
                m.extra.set_main_hand(Some("minecraft:chorus_fruit".into()));
                // Past the 600 ticks `Fox.aiStep` waits before it finishes the item.
                m.extra.ints[TICKS_SINCE_EATEN] = 601;
                let mut events = Vec::new();
                ai_step(
                    &mut m,
                    w,
                    &mut crate::health::TestLevel::new(0).level(),
                    &mut events,
                );
                assert_ne!(m.position, Vec3::new(0.5, 1.0, 0.5), "the fruit moved it");
                // `Entity.randomTeleport` drops the drawn height by one per
                // step until the block below it is ground: just above the stone.
                assert!(
                    (1.0..2.0).contains(&m.position.y),
                    "it stands on the stone floor, got {}",
                    m.position.y
                );
                assert_eq!(m.velocity, velocity, "randomTeleport preserves motion");
                let entity = events
                    .iter()
                    .position(|e| matches!(e, MobEvent::EntityEvent { event: 46, .. }))
                    .unwrap();
                let game = events
                    .iter()
                    .position(|e| {
                        matches!(
                            e,
                            MobEvent::GameEvent {
                                event: "minecraft:teleport",
                                ..
                            }
                        )
                    })
                    .unwrap();
                let sound = events
                    .iter()
                    .position(|e| matches!(e, MobEvent::Sound("entity.fox.teleport", ..)))
                    .unwrap();
                let trail = events
                    .iter()
                    .position(|e| matches!(e, MobEvent::LevelEvent { id: 2017, .. }))
                    .unwrap();
                assert!(
                    entity < game && game < sound && sound < trail,
                    "the normal landing, game event, sound and trail preserve vanilla order"
                );
                assert_eq!(m.extra.main_hand_id(), None, "the fruit was eaten");
                assert_eq!(m.extra.ints[TICKS_SINCE_EATEN], 0);
                assert!(
                    events
                        .iter()
                        .any(|e| matches!(e, MobEvent::Sound("entity.fox.teleport", ..))),
                    "the fox's teleport sound: {events:?}"
                );
                assert!(
                    events
                        .iter()
                        .any(|e| matches!(e, MobEvent::LevelEvent { id: 2017, .. })),
                    "the portal trail: {events:?}"
                );
                assert!(
                    events
                        .iter()
                        .any(|e| matches!(e, MobEvent::EntityEvent { event: 46, .. })),
                    "entity event 46: {events:?}"
                );
                // `Consumable.onConsume` ends with `user.gameEvent(EAT)`, at the
                // fox's new position and from the fox itself.
                let eat = events.iter().position(
                    |e| matches!(e, MobEvent::GameEvent { event, .. } if *event == "minecraft:eat"),
                );
                let Some(eat) = eat else {
                    panic!("the eat game event: {events:?}");
                };
                assert!(
                    matches!(&events[eat], MobEvent::GameEvent { at, source: 1, .. } if *at == [m.position.x, m.position.y, m.position.z]),
                    "at its feet, from itself: {:?}",
                    events[eat]
                );
            },
        );
        // Without the vanilla data under .local/horizon-client (CI's unit
        // tests) there is no fox to feed: the test has nothing to check.
        assert!(ran, "vanilla data is missing");
    }

    /// `Consumable.onConsume` runs the whole of a golden apple's consume, not
    /// just its effects: the two eat sounds (the consumable's, then the food
    /// component's own), `ApplyStatusEffectsConsumeEffect`'s regeneration and
    /// absorption, and `GameEvent.EAT` once they are in place. Vanilla draws the
    /// crumbs of `spawnItemParticles` but hands them to `Level.addParticle`,
    /// which a server does nothing with.
    #[test]
    #[ignore = "daily"]
    fn a_golden_apple_feeds_the_fox_and_posts_the_eat_event() {
        let ran = with_built_test_world(
            &[],
            |_, _| {},
            |w, types| {
                let kind = std::sync::Arc::new(types.types["minecraft:fox"].clone());
                let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
                m.on_ground = true;
                m.extra.set_main_hand(Some("minecraft:golden_apple".into()));
                m.extra.ints[TICKS_SINCE_EATEN] = 601;
                let mut events = Vec::new();
                ai_step(
                    &mut m,
                    w,
                    &mut crate::health::TestLevel::new(0).level(),
                    &mut events,
                );
                // `ApplyStatusEffectsConsumeEffect`: regeneration II for 100
                // ticks, then absorption for 2400.
                assert!(
                    m.extra
                        .effects
                        .iter()
                        .any(|e| (e.id, e.duration, e.amplifier)
                            == ("minecraft:regeneration", 100, 1)),
                    "{:?}",
                    m.extra.effects
                );
                assert!(
                    m.extra
                        .effects
                        .iter()
                        .any(|e| (e.id, e.duration, e.amplifier)
                            == ("minecraft:absorption", 2400, 0)),
                    "{:?}",
                    m.extra.effects
                );
                assert_eq!(m.absorption, 4.0, "a level of absorption is four halves");
                let eat_sounds: Vec<_> = events
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| {
                        matches!(e, MobEvent::SoundId(name, ..) if name == "minecraft:entity.generic.eat")
                    })
                    .collect();
                assert_eq!(eat_sounds.len(), 2, "{events:?}");
                let MobEvent::SoundId(_, at, volume, pitch) = eat_sounds[1].1 else {
                    unreachable!()
                };
                assert_eq!(*volume, 1.0, "the food's own sound is at full volume");
                assert_eq!(*at, [0.5, 64.0, 0.5]);
                // `Mth.randomBetween`/`triangle(1.0, 0.4)`: 0.6 to 1.4.
                assert!((0.6..=1.4).contains(pitch), "its pitch is drawn: {pitch}");
                assert_eq!(m.extra.main_hand_id(), None, "the apple was eaten");
                assert_eq!(m.extra.ints[TICKS_SINCE_EATEN], 0);
                let eat = events.iter().position(
                    |e| matches!(e, MobEvent::GameEvent { event, .. } if *event == "minecraft:eat"),
                );
                let Some(eat) = eat else {
                    panic!("the eat game event: {events:?}");
                };
                assert!(
                    eat > eat_sounds[1].0,
                    "the event comes after the sounds, as vanilla's last step"
                );
                assert!(
                    matches!(&events[eat], MobEvent::GameEvent { at, source: 1, .. } if *at == [0.5, 64.0, 0.5]),
                    "at its feet, from itself: {:?}",
                    events[eat]
                );
            },
        );
        // Without the vanilla data under .local/horizon-client (CI's unit
        // tests) there is no fox to feed: the test has nothing to check.
        assert!(ran, "vanilla data is missing");
    }
    #[cfg(test)]
    mod alertable_tests {
        use super::*;
        use crate::mobs::sensor_scan_tests::kind;
        use crate::mobs::world::{test_player, with_test_world};
        use std::sync::Arc;

        /// `Fox.FoxBehaviorGoal.alertable` uses
        /// `TargetingConditions.forCombat().range(12)`, so an invisible player at
        /// eleven blocks does not keep the fox alert, while a visible one does.
        #[test]
        #[ignore = "daily"]
        fn an_invisible_player_far_away_is_not_alerting() {
            let mut outcomes = Vec::new();
            if !with_test_world(&[], |w, _| {
                for invisible in [false, true] {
                    let mut world = w.clone();
                    let mut p = test_player(Vec3::new(11.5, 64.0, 0.5));
                    p.invisible = invisible;
                    world.player = Some(p);
                    let mut fox_kind = (*kind()).clone();
                    fox_kind.species = Species::Fox;
                    let mut fox = Mob::new(1, Arc::new(fox_kind), Vec3::new(0.5, 64.0, 0.5), 0.0);
                    fox.ai.goals.add(
                        1,
                        Perch {
                            rel: [1.0, 0.0],
                            look_time: 0,
                            looks_remaining: 0,
                        },
                    );
                    let mut lr = crate::health::TestLevel::new(0);
                    let mut events = Vec::new();
                    let mut cx = Cx {
                        w: &world,
                        level: &mut lr.level(),
                        events: &mut events,
                    };
                    let mut goals = std::mem::take(&mut fox.ai.goals);
                    let mut ran = false;
                    for _ in 0..5000 {
                        goals.tick(&mut fox, &mut cx);
                        if goals.is_running("Perch") {
                            ran = true;
                            break;
                        }
                    }
                    outcomes.push(ran);
                    fox.ai.goals = goals;
                }
            }) {
                return;
            }
            assert_eq!(
                outcomes,
                vec![false, true],
                "a visible player at eleven keeps it alert; an invisible one does not"
            );
        }
    }

    mod sleep_tests {
        use super::*;
        use crate::health::TestLevel;
        use crate::mobs::sensor_scan_tests::kind;
        use crate::mobs::world::with_test_world;
        use std::sync::Arc;

        /// `Fox.FoxSleepGoal.canUse` refuses to sleep while `xxa`, `yya` or
        /// `zza` is nonzero, even when already asleep.
        #[test]
        #[ignore = "daily"]
        fn a_fox_with_movement_input_does_not_sleep() {
            let mut outcomes = Vec::new();
            if !with_test_world(&[], |w, _| {
                for moving in [false, true] {
                    let mut kind = (*kind()).clone();
                    kind.species = Species::Fox;
                    let mut fox = Mob::new(1, Arc::new(kind), Vec3::new(0.5, 64.0, 0.5), 0.0);
                    set_flag(&mut fox, SLEEPING, true);
                    if moving {
                        fox.ai.xxa = 1.0;
                    }
                    fox.ai.goals.add(1, Sleep { countdown: 0 });
                    let mut lr = TestLevel::new(0);
                    let mut events = Vec::new();
                    let mut cx = Cx {
                        w,
                        level: &mut lr.level(),
                        events: &mut events,
                    };
                    let mut goals = std::mem::take(&mut fox.ai.goals);
                    goals.tick(&mut fox, &mut cx);
                    outcomes.push(goals.is_running("Sleep"));
                    fox.ai.goals = goals;
                }
            }) {
                return;
            }
            assert_eq!(
                outcomes,
                vec![true, false],
                "a still fox stays asleep; a moving one does not"
            );
        }
    }

    /// `FoxSleepGoal.canSleep` reads `Level.isBrightOutside`: a sheltered
    /// fox sleeps by overworld day, but never in a fixed-time dimension,
    /// however bright its sky.
    #[test]
    #[ignore = "daily"]
    fn a_sheltered_fox_never_sleeps_in_a_fixed_time_dimension() {
        use crate::mobs::sensor_scan_tests::kind;
        use crate::mobs::world::with_built_test_world;
        use std::sync::Arc;
        let shade =
            |world: &mut crate::world::World, registry: &horizon_world::registry::BlockRegistry| {
                for cx in -1..=1 {
                    for cz in -1..=1 {
                        world
                            .chunks
                            .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
                    }
                }
                let stone = registry.default_state("minecraft:stone").unwrap();
                world.set(0, 0, 0, stone).unwrap();
                // Skylight 14 at the fox's head block (0, 2, 0): not the full
                // sky `canSeeSky` asks for, but bright enough that the animal
                // walk-target value (magic brightness - 0.5) is not negative.
                let chunk = Arc::make_mut(world.chunks.get_mut(&(0, 0)).unwrap());
                let section = Arc::make_mut(&mut chunk.sections[4]);
                let head = crate::chunk::index(0, 2, 0);
                section.light = crate::chunk::Light::full(&std::array::from_fn(|i| {
                    if i == head { 0xE0 } else { 0 }
                }));
            };
        let mut outcomes = Vec::new();
        if !with_built_test_world(&[], shade, |w, _| {
            for end in [false, true] {
                let mut world = w.clone();
                if end {
                    world.dimension_type =
                        horizon_world::dimension_type::DimensionFacts::vanilla("minecraft:the_end")
                            .unwrap();
                }
                let mut fox_kind = (*kind()).clone();
                fox_kind.species = Species::Fox;
                let fox = Mob::new(1, Arc::new(fox_kind), Vec3::new(0.5, 1.0, 0.5), 0.0);
                outcomes.push(Sleep { countdown: 0 }.can_sleep(&fox, &world));
            }
        }) {
            return;
        }
        assert_eq!(
            outcomes,
            vec![true, false],
            "sheltered by day it sleeps overworld-side; in the End, never"
        );
    }
}

#[cfg(test)]
mod seek_shelter_tests {
    use super::*;
    use crate::health::TestLevel;
    use crate::mobs::sensor_scan_tests::kind;
    use crate::mobs::world::with_built_test_world;
    use std::sync::Arc;

    /// A village bell at (5, 1, 5), and the section the fox stands in lit as
    /// shade everywhere but its own block: sky above the fox, a roof beside it.
    fn village_with_shade(
        world: &mut crate::world::World,
        registry: &horizon_world::registry::BlockRegistry,
    ) {
        for cx in -1..=1 {
            for cz in -1..=1 {
                world
                    .chunks
                    .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
            }
        }
        let bell = registry.default_state("minecraft:bell").unwrap();
        world.set(5, 1, 5, bell).unwrap();
        let chunk = Arc::make_mut(world.chunks.get_mut(&(0, 0)).unwrap());
        // Section 4 is y 0..16: the one the fox stands in.
        let section = Arc::make_mut(&mut chunk.sections[4]);
        let lit = crate::chunk::index(0, 1, 0);
        section.light =
            crate::chunk::Light::full(&std::array::from_fn(|i| if i == lit { 0xF0 } else { 0 }));
    }

    /// A villager of a village whose bell is at (5, 1, 5): the fox's section.
    fn villager_of_the_bell() -> Seen {
        let mut kind = (*kind()).clone();
        kind.species = Species::Villager;
        let mut seen = Mob::new(2, Arc::new(kind), Vec3::new(5.5, 1.0, 5.5), 0.0)
            .seen(None, &crate::items::Items::empty());
        seen.meeting = Some([5, 1, 5]);
        seen
    }

    /// `SeekShelterGoal.canUse` for a fox under open sky, its 100-tick wait
    /// over, `others` being the only villagers there are; `end` puts the fox
    /// in a fixed-time dimension (bright outside is then never true).
    fn seeks_shelter(others: &[Seen], end: bool) -> Option<bool> {
        let mut out = None;
        let ran = with_built_test_world(others, village_with_shade, |w, types| {
            let mut world = w.clone();
            if end {
                world.dimension_type =
                    horizon_world::dimension_type::DimensionFacts::vanilla("minecraft:the_end")
                        .unwrap();
            }
            let kind = Arc::new(types.types["minecraft:fox"].clone());
            let mut fox = Mob::new(1, kind, Vec3::new(0.5, 1.0, 0.5), 0.0);
            let mut goal = SeekShelter::new(1.25);
            goal.interval = 0;
            let mut level = TestLevel::new(0);
            let mut events = Vec::new();
            let mut cx = Cx {
                w: &world,
                level: &mut level.level(),
                events: &mut events,
            };
            out = Some(goal.can_use(&mut fox, &mut cx));
        });
        let _ = ran;
        out
    }

    /// `Fox.SeekShelterGoal.canUse`: under open sky by day a fox looks for
    /// shade, but not while it stands in a village (`ServerLevel.isVillage`):
    /// there it stays out in the sun.
    #[test]
    #[ignore = "daily"]
    fn a_village_fox_does_not_look_for_shade() {
        let (Some(open), Some(village)) = (
            seeks_shelter(&[], false),
            seeks_shelter(&[villager_of_the_bell()], false),
        ) else {
            // No prepared resources under .local/horizon-client (CI).
            return;
        };
        assert!(open, "outside a village the fox looks for shade");
        assert!(!village, "inside a village it stays in the open");
    }

    /// `village_with_shade` with a dim sky light (14 of 15) on the shaded
    /// block beside the fox's: `SleepGoal`'s shelter test also wants a walk
    /// target value there, which an animal scores from the light, and a
    /// fully dark block scores below zero.
    fn village_with_dim_shade(
        world: &mut crate::world::World,
        registry: &horizon_world::registry::BlockRegistry,
    ) {
        village_with_shade(world, registry);
        let chunk = Arc::make_mut(world.chunks.get_mut(&(0, 0)).unwrap());
        let section = Arc::make_mut(&mut chunk.sections[4]);
        if let crate::chunk::Light::Full(lit) = &mut section.light {
            // The shelter test reads at the fox's head block; light both
            // rows it can name from a fox standing at y 1.
            let mut packed = [0u8; 4096];
            for (i, v) in packed.iter_mut().enumerate() {
                *v = lit.sky.get(i) << 4 | lit.block.get(i);
            }
            packed[crate::chunk::index(1, 1, 0)] = 0xE0;
            packed[crate::chunk::index(1, 2, 0)] = 0xE0;
            lit.sky = crate::chunk::NibbleRows::from_high(&packed);
            lit.block = crate::chunk::NibbleRows::from_low(&packed);
        }
    }

    /// `Fox.SeekShelterGoal.canUse` and `Fox.SleepGoal.canSleep` both gate on
    /// `Level.isBrightOutside`: in a fixed-time dimension (the End) a fox
    /// under open sky seeks no shelter, and one in the shade does not nap,
    /// however bright the sky-darken reads.
    #[test]
    #[ignore = "daily"]
    fn a_fixed_time_fox_neither_seeks_shelter_nor_sleeps() {
        let mut outcomes = None;
        let ran = with_built_test_world(&[], village_with_dim_shade, |w, types| {
            let kind = Arc::new(types.types["minecraft:fox"].clone());
            let mut end = w.clone();
            end.dimension_type =
                horizon_world::dimension_type::DimensionFacts::vanilla("minecraft:the_end")
                    .unwrap();
            let mut results = Vec::new();
            for world in [w, &end] {
                assert!(world.daylight, "the sky-darken forgets fixed time");
                let mut open_fox = Mob::new(1, kind.clone(), Vec3::new(0.5, 1.0, 0.5), 0.0);
                let mut goal = SeekShelter::new(1.25);
                goal.interval = 0;
                let mut level = TestLevel::new(0);
                let mut events = Vec::new();
                let mut cx = Cx {
                    w: world,
                    level: &mut level.level(),
                    events: &mut events,
                };
                let seeks = goal.can_use(&mut open_fox, &mut cx);
                let shaded_fox = Mob::new(1, kind.clone(), Vec3::new(1.5, 1.0, 0.5), 0.0);
                let sleeps = Sleep { countdown: 0 }.can_sleep(&shaded_fox, world);
                results.push((seeks, sleeps));
            }
            outcomes = Some(results);
        });
        assert!(ran, "vanilla data is missing");
        let results = outcomes.expect("the test world ran");
        assert_eq!(
            results,
            [(true, true), (false, false)],
            "overworld: seeks shelter and sleeps in shade; fixed time: neither"
        );
    }

    /// `SeekShelterGoal.canUse` reads `Level.isBrightOutside`, which a
    /// fixed-time dimension (the End) never is, however bright its sky: the
    /// same open-sky fox looks for shade overworld-side only.
    #[test]
    #[ignore = "daily"]
    fn a_fox_in_the_end_does_not_look_for_shade() {
        let (Some(open), Some(end)) = (seeks_shelter(&[], false), seeks_shelter(&[], true)) else {
            return;
        };
        assert!(open, "overworld day under open sky: looks for shade");
        assert!(!end, "in the End it is never bright outside");
    }
}

#[cfg(test)]
mod defend_tests {
    use super::*;
    use crate::health::TestLevel;
    use crate::mobs::sensor_scan_tests::kind;
    use crate::mobs::world::{test_player, with_built_test_world};
    use std::sync::Arc;

    /// The player the fox trusts, and the zombie that just hit it.
    const TRUSTED: [i32; 4] = [3, 1, 4, 1];
    const ZOMBIE: u32 = 9;

    fn zombie() -> Seen {
        let mut kind = (*kind()).clone();
        kind.species = Species::Zombie;
        Mob::new(ZOMBIE, Arc::new(kind), Vec3::new(0.5, 64.0, 3.5), 0.0)
            .seen(None, &crate::items::Items::empty())
    }

    /// `Fox.DefendTrustedTargetGoal`: a fox whose trusted player was hit takes
    /// that attacker as its target, growls (`FOX_AGGRO`), sets `DEFENDING` and
    /// drops the flag when the goal stops.
    #[test]
    #[ignore = "daily"]
    fn a_fox_defends_the_player_it_trusts() {
        let ran = with_built_test_world(
            &[zombie()],
            |_, _| {},
            |w, types| {
                let mut world = w.clone();
                let mut player = test_player(Vec3::new(0.5, 64.0, 1.5));
                player.uuid = TRUSTED;
                // `getLastHurtByMob` of the trusted player, and when.
                player.hurt_by = Some((crate::mobs::HurtWho::Mob(ZOMBIE), world.game_time));
                world.player = Some(player);
                let kind = Arc::new(types.types["minecraft:fox"].clone());
                let mut fox = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
                add_trusted_entity(&mut fox, TRUSTED);
                register(&mut fox);
                let mut targets = std::mem::take(&mut fox.ai.targets);
                let mut level = TestLevel::new(0);
                let mut events = Vec::new();
                let mut cx = Cx {
                    w: &world,
                    level: &mut level.level(),
                    events: &mut events,
                };
                // `NearestAttackableTargetGoal`'s random interval: one try in five,
                // so tick until the goal takes its turn.
                let mut started = false;
                for _ in 0..40 {
                    cx.events.clear();
                    targets.tick(&mut fox, &mut cx);
                    if targets.is_running("DefendTrustedTargetGoal") {
                        started = true;
                        break;
                    }
                }
                assert!(started, "the fox took the defend goal");
                assert_eq!(
                    fox.ai.target,
                    Some(Who::Mob(ZOMBIE)),
                    "it targets the attacker"
                );
                assert!(flag(&fox, DEFENDING), "and is defending");
                assert!(
                    cx.events.iter().any(|e| matches!(
                        e,
                        MobEvent::Sound("entity.fox.aggro", at, 1.0, 1.0)
                            if *at == [0.5, 64.0, 0.5]
                    )),
                    "with a growl at its feet: {:?}",
                    cx.events
                );
                // Out of the follow range the goal stops (`TargetGoal.stop`), and
                // `Fox.setTarget(null)` ends the defence.
                fox.position = Vec3::new(0.5, 64.0, 400.0);
                targets.tick(&mut fox, &mut cx);
                fox.ai.targets = targets;
                assert!(!flag(&fox, DEFENDING), "the stopped goal ends the defence");
                assert_eq!(fox.ai.target, None, "and drops the target");
            },
        );
        assert!(ran, "vanilla data is missing");
    }

    fn zombie_at(position: Vec3, invisible: bool) -> Seen {
        let mut kind = (*kind()).clone();
        kind.species = Species::Zombie;
        let mut m = Mob::new(ZOMBIE, Arc::new(kind), position, 0.0);
        m.invisible = invisible;
        m.seen(None, &crate::items::Items::empty())
    }

    /// `DefendTrustedTargetGoal.canUse` through `TargetingConditions.test`
    /// for combat: an attacker allied to the fox (`isAlliedTo`) is never
    /// defended against, and an invisible attacker's range shrinks with its
    /// visibility (floored at 2 blocks), so one ten blocks away is unseen
    /// where a visible one is defended against.
    #[test]
    #[ignore = "daily"]
    fn a_fox_defends_only_against_the_seen_and_not_its_allies() {
        use crate::mobs::Teams;
        use crate::mobs::world::with_test_world;
        use crate::scoreboard::Scoreboard;
        use std::collections::HashMap;
        let mut board = Scoreboard::default();
        board.add_team("t");
        board.add_to_team("fox", "t");
        board.add_to_team("zombie", "t");
        let allied = Teams {
            player: None,
            mobs: HashMap::from([
                (1, board.players_team("fox").expect("the fox's team")),
                (
                    ZOMBIE,
                    board.players_team("zombie").expect("the zombie's team"),
                ),
            ]),
        };
        let far = Vec3::new(0.5, 64.0, 10.5);
        let near = Vec3::new(0.5, 64.0, 2.0);
        let cases: [(&str, Seen, bool, bool); 4] = [
            (
                "a visible stranger ten blocks away",
                zombie_at(far, false),
                false,
                true,
            ),
            (
                "that same zombie, invisible",
                zombie_at(far, true),
                false,
                false,
            ),
            (
                "the invisible zombie, up close",
                zombie_at(near, true),
                false,
                true,
            ),
            (
                "the visible zombie, on the fox's team",
                zombie_at(far, false),
                true,
                false,
            ),
        ];
        for (name, seen, on_team, expect) in cases {
            let mut out = None;
            let ran = with_test_world(&[seen], |w, types| {
                let mut world = w.clone();
                if on_team {
                    world.teams = Arc::new(allied.clone());
                }
                let kind = Arc::new(types.types["minecraft:fox"].clone());
                let mut fox = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
                out = Some(can_defend(&mut fox, &world, Who::Mob(ZOMBIE)));
            });
            let Some(out) = out.filter(|_| ran) else {
                return;
            };
            assert_eq!(out, expect, "{name}");
        }
    }
}

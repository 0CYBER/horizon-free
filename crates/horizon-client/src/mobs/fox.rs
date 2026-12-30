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

mod hunt;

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
            let visibility = w.player_visibility(p, m.id, p.visibility_percent(&m.kind.id));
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
    g.add(1, hunt::Faceplant { countdown: 0 });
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
    g.add(5, hunt::StalkPrey);
    g.add(6, hunt::Pounce);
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
        remainder: Option<crate::items::ItemStack>,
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
            m.extra.set_main_hand_stack(remainder);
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
    );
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
    // consumable's sound again, at full volume, when it has one (26.4's
    // optional sound). A fox is no player, so it eats no food and does not burp.
    if food.is_some()
        && let Some(sound) = &consumable.sound
    {
        let pitch = m.random.triangle_float(1.0, 0.4);
        let at = [m.position.x, m.position.y, m.position.z];
        events.push(MobEvent::SoundId(sound.clone(), at, 1.0, pitch));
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
    fn consume_sound_override(
        &mut self,
        stack: crate::items::ItemStack,
    ) -> Result<Option<String>, Infallible> {
        Ok(self.consume_sound.map(|sound| sound(&stack)))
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
/// A trusted player never masks another player who would wake the fox.
fn alertable_players<'a>(
    m: &Mob,
    peaceful: bool,
    mut players: impl Iterator<Item = &'a super::PlayerView>,
    visibility: impl Fn(&super::PlayerView) -> f64,
) -> bool {
    // Combat targeting excludes players in Peaceful.
    if peaceful {
        return false;
    }
    let area = m.bounds().inflate(Vec3::new(12.0, 6.0, 12.0));
    players.any(|p| {
        p.alive
            && !p.creative
            && !p.spectator
            && !p.hidden
            && !p.invulnerable
            && !p.allies.contains(&m.id)
            && !p.sleeping
            && !p.sneaking
            && p.bounds.intersects(area)
            && !trusts(m, p.uuid)
            && {
                let range = (12.0 * visibility(p)).max(2.0);
                m.distance_sqr(p.position) <= range * range
            }
    })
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
    let players = w.level_players().map(|(_, p)| p);
    mob || alertable_players(m, w.difficulty.base == 0, players, |p| {
        w.player_visibility(p, m.id, p.visibility_percent(&m.kind.id))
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
        self.rel = [jmath::cos(angle), jmath::sin(angle)];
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
fn test_fox() -> Mob {
    let mut kind = crate::mobs::sensor_scan_tests::kind();
    let k = std::sync::Arc::make_mut(&mut kind);
    k.id = "minecraft:fox".into();
    k.species = Species::Fox;
    Mob::new(1, kind, Vec3::ZERO, 0.0)
}

#[cfg(test)]
mod trust_tests;

#[cfg(test)]
mod trust_breed_tests;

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
mod pickup_tests;

#[cfg(test)]
mod consume_tests;

#[cfg(test)]
mod seek_shelter_tests;

#[cfg(test)]
mod defend_tests;

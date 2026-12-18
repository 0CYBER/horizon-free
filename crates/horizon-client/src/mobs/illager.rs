//! Illagers outside raids: pillagers (crossbow charging and volleys) and
//! vindicators (axes, Johnny), with `IllagerModel`'s arm poses.
use super::{
    Mob, MobEvent, Species, Who,
    anim::{Poses, State},
    goals::{
        Cx, Float, Goal, HurtByTarget, LOOK, LookAtPlayer, MOVE, MeleeAttack, NearestTarget, Prey,
        Stroll, goal_clone, reduced,
    },
};
use crate::items::ItemStack;
use crate::projectiles::{Projectile, ProjectileKind};
use horizon_core::geometry::trig::{DEG_TO_RAD, Mth};
use horizon_core::{geometry::Vec3, random::RandomSource};
use std::f32::consts::PI;

/// The target selector of `Pillager.registerGoals`,
/// `Vindicator.registerGoals` and `Evoker.registerGoals`; the evoker's player
/// and villager goals keep an unseen target 300 ticks (`setUnseenMemoryTicks`).
fn targets(m: &mut Mob, villagers_seen: bool) {
    let mut hurt = HurtByTarget::new().alert();
    hurt.ignore = vec![
        Species::Pillager,
        Species::Vindicator,
        Species::Witch,
        Species::Evoker,
        Species::Illusioner,
        Species::Vex,
        Species::Ravager,
    ];
    m.ai.targets.add(1, hurt);
    let memory = if m.species() == Species::Evoker {
        300
    } else {
        60
    };
    m.ai.targets
        .add(2, NearestTarget::player(true).unseen_memory(memory));
    m.ai.targets.add(
        3,
        NearestTarget::species(
            &[Species::Villager, Species::WanderingTrader],
            villagers_seen,
        )
        .unseen_memory(memory),
    );
    m.ai.targets
        .add(3, NearestTarget::species(&[Species::IronGolem], true));
}
/// `AvoidEntityGoal<>(this, Creaking.class, 8.0F, walk, sprint)`.
fn avoid_creaking(walk: f64, sprint: f64) -> super::goals::AvoidEntity {
    super::goals::AvoidEntity::new(
        super::goals::Avoid::Species(vec![Species::Creaking]),
        8.0,
        walk,
        sprint,
    )
}
pub fn register_pillager(m: &mut Mob) {
    let g = &mut m.ai.goals;
    g.add(0, Float);
    g.add(1, avoid_creaking(1.0, 1.2));
    g.add(2, super::raider::HoldGroundAttack::new(10.0));
    g.add(3, CrossbowAttack::new(1.0, 8.0));
    g.add(8, Stroll::new(0.6));
    g.add(9, LookAtPlayer::new(15.0).probability(1.0));
    g.add(10, LookAtPlayer::mobs(15.0));
    targets(m, false);
}
pub fn register_vindicator(m: &mut Mob) {
    let g = &mut m.ai.goals;
    g.add(0, Float);
    g.add(1, avoid_creaking(1.0, 1.2));
    g.add(2, super::doors::BreakDoor::vindicator());
    g.add(3, super::doors::RaiderOpenDoor::default());
    g.add(4, super::raider::HoldGroundAttack::new(10.0));
    g.add(5, MeleeAttack::new(1.0, false));
    g.add(8, Stroll::new(0.6));
    g.add(9, LookAtPlayer::new(3.0).probability(1.0));
    g.add(10, LookAtPlayer::mobs(8.0));
    targets(m, true);
    // VindicatorJohnnyAttackGoal: a vindicator that was named Johnny attacks
    // any living entity, other raiders included. The flag is a latch
    // (`Vindicator.setCustomName` sets it and never clears it), not the name in
    // front of the mob now, so a rename keeps the goal.
    m.ai.targets.add(
        4,
        NearestTarget::new(Prey::Filter(|_| true), true)
            .interval(0)
            .when(|m, _| m.extra.johnny),
    );
}
/// `Vindicator.customServerAiStep`: its navigation opens doors while a raid
/// is at its position.
pub fn vindicator_server_ai_step(m: &mut Mob) {
    // `Vindicator.setCustomName`'s latch, taken from the live name: a name that
    // became `Johnny` sets it, and nothing clears it (`addAdditionalSaveData`
    // saves it for the next load).
    if m.custom_name.as_deref() == Some("Johnny") {
        m.extra.johnny = true;
    }
    if super::doors::can_navigate_ground(m) {
        m.ai.nav.can_open_doors = super::raider::state(m).is_some_and(|s| s.raided);
    }
}
// Evoker state: `counter` spellCastingTickCount, `variant2` the spell
// being cast (0 none, 1 vexes, 2 fangs, 3 wololo), `counter2` the wololo
// sheep's id.
pub fn register_evoker(m: &mut Mob) {
    let g = &mut m.ai.goals;
    g.add(0, Float);
    g.add(1, CastingSpell);
    g.add(
        2,
        super::goals::AvoidEntity::new(super::goals::Avoid::Player, 8.0, 0.6, 1.0),
    );
    g.add(3, avoid_creaking(0.6, 1.0));
    g.add(4, UseSpell::new(Spell::Vexes));
    g.add(5, UseSpell::new(Spell::Fangs));
    g.add(6, UseSpell::new(Spell::Wololo));
    g.add(8, Stroll::new(0.6));
    g.add(9, LookAtPlayer::new(3.0).probability(1.0));
    g.add(10, LookAtPlayer::mobs(8.0));
    targets(m, false);
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Spell {
    Vexes = 1,
    Fangs = 2,
    Wololo = 3,
}
/// `IllagerSpell.spellColor` as `(float)` red, green and blue, by spell id
/// (1 summon vex, 2 fangs, 3 wololo, 4 disappear, 5 blindness).
fn spell_color(id: u8) -> [f32; 3] {
    match id {
        1 => [0.7, 0.7, 0.8],
        2 => [0.4, 0.3, 0.35],
        3 => [0.7, 0.5, 0.2],
        4 => [0.3, 0.3, 0.8],
        5 => [0.1, 0.1, 0.2],
        _ => [0.0; 3],
    }
}
/// The client half of `SpellcasterIllager.tick`: while the casting-spell data
/// is above 0, two `entity_effect` particles in the spell's colour, one at each
/// hand, which swing with the body and a wobble of the age.
pub fn cast_particles(m: &Mob, events: &mut Vec<MobEvent>) {
    if m.extra.variant2 == 0 {
        return;
    }
    let [r, g, b] = spell_color(m.extra.variant2);
    let angle = m.body_yaw * DEG_TO_RAD + (m.age as f32 * 0.6662).mcos() * 0.25;
    let (cos, sin) = (f64::from(angle.mcos()), f64::from(angle.msin()));
    let scale = super::riders::scale(m);
    let (reach, height) = (0.6 * scale, 1.8 * scale);
    let p = m.position;
    for side in [1.0, -1.0] {
        events.push(MobEvent::ParticleColored {
            at: [
                p.x + side * cos * reach,
                p.y + height,
                p.z + side * sin * reach,
            ],
            color: [r, g, b],
        });
    }
}
/// `SpellcasterCastingSpellGoal`: stand still facing the target while a
/// spell is cast.
#[derive(Clone, Debug)]
pub(super) struct CastingSpell;
impl Goal for CastingSpell {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | LOOK
    }
    fn can_use(&mut self, m: &mut Mob, _cx: &mut Cx) -> bool {
        m.extra.counter > 0
    }
    fn start(&mut self, m: &mut Mob, _cx: &mut Cx) {
        m.ai.nav.stop();
    }
    fn stop(&mut self, m: &mut Mob, _cx: &mut Cx) {
        m.extra.variant2 = 0;
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let look = match m.target_info(cx.w) {
            Some(t) => Some([t.position.x, t.eye_y, t.position.z]),
            None => {
                let id = m.extra.counter2 as u32;
                cx.w.others
                    .iter()
                    .find(|s| s.id == id)
                    .map(|s| [s.position.x, s.eye_y, s.position.z])
            }
        };
        if let Some(at) = look {
            let (y, x) = (m.kind.head_rot_speed, m.kind.max_head_x_rot);
            m.look_at_speed(at, y, x);
        }
    }
}
/// `SpellcasterUseSpellGoal` with the evoker's three spells.
#[derive(Clone, Debug)]
struct UseSpell {
    spell: Spell,
    warmup: i32,
    next: i64,
}
impl UseSpell {
    fn new(spell: Spell) -> Self {
        Self {
            spell,
            warmup: 0,
            next: 0,
        }
    }
    /// (warm-up, casting time, interval, prepare sound).
    fn timing(&self) -> (i32, i32, i64, &'static str) {
        match self.spell {
            Spell::Vexes => (20, 100, 340, "entity.evoker.prepare_summon"),
            Spell::Fangs => (20, 40, 100, "entity.evoker.prepare_attack"),
            Spell::Wololo => (40, 60, 140, "entity.evoker.prepare_wololo"),
        }
    }
}
impl Goal for UseSpell {
    goal_clone!();
    fn flags(&self) -> u8 {
        0
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let age = i64::from(m.age);
        if self.spell == Spell::Wololo {
            // EvokerWololoSpellGoal.canUse: a blue sheep within the box
            // (16 sideways, 4 up or down) and `range(16)`, no target, griefing on.
            if m.ai.target.is_some()
                || m.extra.counter > 0
                || age < self.next
                || !cx.w.can_grief(m.id)
            {
                return false;
            }
            let p = m.position;
            let sheep: Vec<u32> =
                cx.w.others
                    .iter()
                    .filter(|s| {
                        s.species == Species::Sheep
                            && s.alive
                            && s.color == 11
                            && (s.position.x - p.x).abs() <= 16.0
                            && (s.position.y - p.y).abs() <= 4.0
                            && (s.position.z - p.z).abs() <= 16.0
                            && {
                                // `TargetingConditions.forNonCombat().range(16)`:
                                // `getVisibilityPercent` scales the range, with a
                                // floor of 2. The sheep's `isInvisible` is the
                                // flag (or the effect, which sets it).
                                let range = cx.w.reach_sqr(s.id, m, 16.0).sqrt();
                                s.position.distance_squared(p) <= range * range
                            }
                    })
                    .map(|s| s.id)
                    .collect();
            if sheep.is_empty() {
                return false;
            }
            let pick = m.random.next_int_bound(sheep.len() as i32).unwrap_or(0) as usize;
            m.extra.counter2 = sheep[pick] as i32;
            return true;
        }
        if !m.target_info(cx.w).is_some_and(|t| t.alive) || m.extra.counter > 0 || age < self.next {
            return false;
        }
        if self.spell == Spell::Vexes {
            // EvokerSummonSpellGoal: fewer vexes within `range(16)` than a
            // roll of 1..8.
            let p = m.position;
            let vexes =
                cx.w.others
                    .iter()
                    .filter(|s| {
                        s.species == Species::Vex
                            && s.alive
                            && s.position.distance_squared(p) <= 16.0 * 16.0
                    })
                    .count() as i32;
            return m.random.next_int_bound(8).unwrap_or(0) + 1 > vexes;
        }
        true
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if self.spell == Spell::Wololo {
            return m.extra.counter2 != 0 && self.warmup > 0;
        }
        m.target_info(cx.w).is_some_and(|t| t.alive) && self.warmup > 0
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        let (warmup, casting, interval, sound) = self.timing();
        self.warmup = reduced(warmup);
        m.extra.counter = casting;
        self.next = i64::from(m.age) + interval;
        cx.events.extend(m.play_sound(sound, 1.0, 1.0));
        m.extra.variant2 = self.spell as u8;
    }
    fn stop(&mut self, m: &mut Mob, _cx: &mut Cx) {
        if self.spell == Spell::Wololo {
            m.extra.counter2 = 0;
        }
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.warmup -= 1;
        if self.warmup != 0 {
            return;
        }
        match self.spell {
            Spell::Vexes => summon_vexes(m, cx),
            Spell::Fangs => cast_fangs(m, cx),
            Spell::Wololo => {
                let id = m.extra.counter2 as u32;
                if id != 0 {
                    cx.events.push(MobEvent::Wololo { mob: id });
                }
            }
        }
        cx.events
            .extend(m.play_sound("entity.evoker.cast_spell", 1.0, 1.0));
    }
}
/// `EvokerSummonSpellGoal.performSpellCasting`: three vexes nearby for 30
/// to 120 seconds.
fn summon_vexes(m: &mut Mob, cx: &mut Cx) {
    let base = [
        m.position.x.floor() as i32,
        m.position.y.floor() as i32,
        m.position.z.floor() as i32,
    ];
    for _ in 0..3 {
        let r = &mut m.random;
        let p = [
            base[0] - 2 + r.next_int_bound(5).unwrap_or(2),
            base[1] + 1,
            base[2] - 2 + r.next_int_bound(5).unwrap_or(2),
        ];
        let life = 20 * (30 + r.next_int_bound(90).unwrap_or(0));
        cx.events.push(MobEvent::SpawnKind {
            kind: "minecraft:vex".into(),
            at: [f64::from(p[0]), f64::from(p[1]), f64::from(p[2])],
            setup: super::SpawnSetup {
                owner_mob: Some(m.id),
                home: Some(p),
                life: Some(life),
                ..Default::default()
            },
        });
        // `serverLevel.gameEvent(ENTITY_PLACE, pos, Context.of(evoker))` after each vex.
        cx.events.push(MobEvent::GameEvent {
            event: "minecraft:entity_place",
            at: [
                f64::from(p[0]) + 0.5,
                f64::from(p[1]) + 0.5,
                f64::from(p[2]) + 0.5,
            ],
            source: m.id,
            state: horizon_world::registry::BlockStateId(0),
        });
    }
}
/// `EvokerAttackSpellGoal.performSpellCasting`: a ring of fangs when the
/// target is close, else a line of sixteen toward it.
fn cast_fangs(m: &mut Mob, cx: &mut Cx) {
    let Some(t) = m.target_info(cx.w) else {
        return;
    };
    let min_y = t.position.y.min(m.position.y);
    let max_y = t.position.y.max(m.position.y) + 1.0;
    let angle = (t.position.z - m.position.z).atan2(t.position.x - m.position.x) as f32;
    let mut place = |x: f64, z: f64, a: f32, delay: i32| {
        if let Some(y) = fang_floor(cx.w, x, z, min_y, max_y) {
            cx.events.push(MobEvent::Fangs {
                at: [x, y, z],
                yaw: a.to_degrees(),
                delay,
                owner: m.id,
            });
        }
    };
    let (x, z) = (m.position.x, m.position.z);
    if m.distance_sqr(t.position) < 9.0 {
        for i in 0..5 {
            let a = angle + i as f32 * PI * 0.4;
            place(
                x + f64::from(a.mcos()) * 1.5,
                z + f64::from(a.msin()) * 1.5,
                a,
                0,
            );
        }
        for i in 0..8 {
            let a = angle + i as f32 * PI * 2.0 / 8.0 + PI * 2.0 / 5.0;
            place(
                x + f64::from(a.mcos()) * 2.5,
                z + f64::from(a.msin()) * 2.5,
                a,
                3,
            );
        }
    } else {
        for i in 0..16 {
            let reach = 1.25 * f64::from(i + 1);
            place(
                x + f64::from(angle.mcos()) * reach,
                z + f64::from(angle.msin()) * reach,
                angle,
                i,
            );
        }
    }
}
/// `createSpellEntity`: the first block below `max_y` whose up face is
/// sturdy, standing on the top of whatever collision shape is in the way.
///
/// The floor test is `BlockState.isFaceSturdy(.., UP)`, not a full cube: a
/// soul sand or mud block is 14/16 high and still supports a fang, where
/// requiring a full collision shape drops the fang into the block.
fn fang_floor(w: &super::MobWorld, x: f64, z: f64, min_y: f64, max_y: f64) -> Option<f64> {
    let (bx, bz) = (x.floor() as i32, z.floor() as i32);
    let mut y = max_y.floor() as i32;
    while y >= min_y.floor() as i32 - 1 {
        let below = w.world.block(bx, y - 1, bz);
        if w.data.state(below).flags & super::data::STURDY_TOP != 0 {
            let here = w.world.block(bx, y, bz);
            let top = if w.facts.is_air(here) {
                0.0
            } else {
                f64::from(w.data.state(here).top)
            };
            return Some(f64::from(y) + top);
        }
        y -= 1;
    }
    None
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Crossbow {
    Uncharged,
    Charging,
    Charged,
    Ready,
}
/// `RangedCrossbowAttackGoal`.
#[derive(Clone, Debug)]
pub(crate) struct CrossbowAttack {
    speed: f64,
    radius_sqr: f64,
    /// Brain (`CrossbowAttack` behaviour) users only: the walk stops at
    /// `BehaviorUtils.isWithinAttackRange(body, target, 1)`, one block
    /// inside the charge range, and movement is the fight activity's walk
    /// target (set whenever the target is unseen or beyond it), not the
    /// goal's see-time and attack-delay rules. Goal users keep `None`.
    walk_stop_sqr: Option<f64>,
    state: Crossbow,
    see_time: i32,
    attack_delay: i32,
    path_delay: i32,
    /// `CrossbowItem.startSoundPlayed` and `midLoadSoundPlayed`.
    sounds_played: [bool; 2],
}
impl CrossbowAttack {
    fn new(speed: f64, radius: f64) -> Self {
        Self {
            speed,
            radius_sqr: radius * radius,
            walk_stop_sqr: None,
            state: Crossbow::Uncharged,
            see_time: 0,
            attack_delay: 0,
            path_delay: 0,
            sounds_played: [false; 2],
        }
    }
}
/// The crossbow goal for other crossbow users (piglins). A piglin's fight
/// activity pairs the `CrossbowAttack` behaviour (it charges within the
/// crossbow's default projectile range, `isWithinAttackRange` margin 0)
/// with `SetWalkTargetFromAttackTargetIfTargetOutOfReach`, which keeps the
/// walk going until the target is within that range less its margin of 1:
/// so the piglin walks and charges between the two, and stops at the
/// inner one.
pub(crate) fn crossbow_goal(speed: f64, radius: f64) -> CrossbowAttack {
    CrossbowAttack {
        walk_stop_sqr: Some((radius - 1.0) * (radius - 1.0)),
        ..CrossbowAttack::new(speed, radius)
    }
}
/// `CrossbowItem.getChargeDuration` of the crossbow in the weapon hand
/// (25 ticks, 5 fewer per level of Quick Charge).
pub fn charge_ticks(m: &Mob) -> i32 {
    25 - 5 * super::gear::level(m, crossbow_gear_slot(m), "minecraft:quick_charge") as i32
}
/// `CrossbowItem.getChargingSounds`: the start and middle sounds of the
/// highest-level `crossbow_charging_sounds` effect (Quick Charge I–III, a
/// higher level taking the last), else `DEFAULT_SOUNDS`. Every set ends on
/// `loading_end`.
fn charging_sounds(quick_charge: u32) -> [Option<&'static str>; 2] {
    match quick_charge {
        0 => [
            Some("item.crossbow.loading_start"),
            Some("item.crossbow.loading_middle"),
        ],
        1 => [Some("item.crossbow.quick_charge_1"), None],
        2 => [Some("item.crossbow.quick_charge_2"), None],
        _ => [Some("item.crossbow.quick_charge_3"), None],
    }
}
/// `CrossbowItem.onUseTick`'s start and middle sounds for a mob that has
/// used its crossbow for `used` ticks of a `charge`-tick charge: each plays
/// once its point (20 % and 50 %) is reached, and both are unheard again
/// while the charge is under the first one. `level.playSound(null, x, y, z,
/// sound, SoundSource.PLAYERS, 0.5F, 1.0F)` at the mob's feet.
fn loading_sounds(
    m: &Mob,
    used: i32,
    charge: i32,
    played: &mut [bool; 2],
    events: &mut Vec<MobEvent>,
) {
    let sounds = charging_sounds(super::gear::level(
        m,
        crossbow_gear_slot(m),
        "minecraft:quick_charge",
    ));
    let percent = used as f32 / charge as f32;
    if percent < 0.2 {
        *played = [false; 2];
    }
    for (i, point) in [0.2f32, 0.5].into_iter().enumerate() {
        if percent >= point && !played[i] {
            played[i] = true;
            if let Some(sound) = sounds[i] {
                events.push(MobEvent::SourcedSound(
                    sound,
                    mod_api::SoundSource::Players,
                    [m.position.x, m.position.y, m.position.z],
                    0.5,
                    1.0,
                ));
            }
        }
    }
}
/// `LivingEntity.isHolding(Items.CROSSBOW)`: either hand may hold it (a
/// pillager spawns with its crossbow in the off hand 11% of the time).
fn holding_crossbow(m: &Mob) -> bool {
    m.extra.main_hand_id() == Some("minecraft:crossbow")
        || m.extra.off_hand_id() == Some("minecraft:crossbow")
}
/// `ProjectileUtil.getWeaponHoldingHand(this, Items.CROSSBOW)`: the main hand
/// when it holds the crossbow, otherwise the off hand.
fn crossbow_off_hand(m: &Mob) -> bool {
    m.extra.main_hand_id() != Some("minecraft:crossbow")
}
pub fn crossbow_slot(m: &Mob) -> usize {
    if crossbow_off_hand(m) {
        horizon_items::equipment::OFFHAND
    } else {
        horizon_items::equipment::MAINHAND
    }
}
/// The gear slot of the weapon hand (`gear`'s hand ordinals match the
/// equipment ones).
fn crossbow_gear_slot(m: &Mob) -> usize {
    if crossbow_off_hand(m) {
        super::gear::OFF
    } else {
        super::gear::MAIN
    }
}

/// `CrossbowItem.setCharged`: the loaded arrow lives in the stack's
/// `charged_projectiles` component, which is what draws it in the crossbow and
/// what `CrossbowItem.isCharged` reads. A mob's held stack carries the
/// components it was spawned or equipped with, so a pillager that loads its
/// own crossbow has to set them itself.
fn set_crossbow_charged(m: &mut Mob, charged: bool) {
    // `CrossbowItem.setCharged` on the weapon-holding hand's stack: nothing
    // happens when that hand holds no crossbow.
    let slot = crossbow_slot(m);
    let Some(mut stack) = m.extra.slot_stack(slot).cloned() else {
        return;
    };
    if &*stack.item != "minecraft:crossbow" {
        return;
    }
    if charged {
        if stack.data().is_some_and(|d| !d.charged.is_empty()) {
            return;
        }
        stack.data_mut().charged = vec![ItemStack::new("minecraft:arrow", 1)];
    } else if stack.data().is_none_or(|d| d.charged.is_empty()) {
        return;
    } else {
        stack.data_mut().charged.clear();
    }
    m.extra.set_slot_stack(slot, Some(stack));
}
impl Goal for CrossbowAttack {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | LOOK
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        holding_crossbow(m)
            && m.ai
                .target
                .and_then(|t| cx.w.target_info(t))
                .is_some_and(|t| {
                    t.alive && !(t.is_player && (t.creative || !t.can_be_seen_as_enemy))
                })
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let valid = m
            .ai
            .target
            .and_then(|t| cx.w.target_info(t))
            .is_some_and(|t| t.alive && !(t.is_player && (t.creative || !t.can_be_seen_as_enemy)));
        valid && holding_crossbow(m)
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        m.ai.aggressive = false;
        m.set_ai_target(cx.w, None);
        self.see_time = 0;
        m.extra.flag = false;
        m.extra.using_item = 0;
        self.state = Crossbow::Uncharged;
        set_crossbow_charged(m, false);
    }
    fn start(&mut self, m: &mut Mob, _: &mut Cx) {
        m.ai.aggressive = true;
    }
    fn every_tick(&self) -> bool {
        true
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let Some(who) = m.ai.target else {
            return;
        };
        let Some(t) = cx.w.target_info(who) else {
            return;
        };
        let sees = m.sees(cx.w, who);
        if sees != (self.see_time > 0) {
            self.see_time = 0;
        }
        self.see_time += if sees { 1 } else { -1 };
        let d2 = m.distance_sqr(t.position);
        // The brain walk target stands while the target is unseen or beyond
        // the stop range; the goal walks until it has seen the target for
        // five ticks inside its radius, and rests while its attack delay
        // runs.
        let needs_to_move = match self.walk_stop_sqr {
            // `closerThan` is strict: the walk stands until the target is
            // strictly inside the stop range.
            Some(stop_sqr) => !sees || d2 >= stop_sqr,
            None => (d2 > self.radius_sqr || self.see_time < 5) && self.attack_delay == 0,
        };
        if needs_to_move {
            self.path_delay -= 1;
            if self.path_delay <= 0 {
                let speed = if self.walk_stop_sqr.is_some() || self.state == Crossbow::Uncharged {
                    self.speed
                } else {
                    self.speed * 0.5
                };
                m.nav_move_to_entity(cx.w, [t.position.x, t.position.y, t.position.z], 1, speed);
                self.path_delay = 20 + m.random.next_int_bound(21).unwrap_or(0);
            }
        } else {
            self.path_delay = 0;
            m.nav_stop();
        }
        m.look_at_speed([t.position.x, t.eye_y, t.position.z], 30.0, 30.0);
        match self.state {
            Crossbow::Uncharged => {
                // `startUsingItem(getWeaponHoldingHand)`: the sounds come from the item as it is used.
                // The brain behaviour charges within its range even while
                // the walk target still stands (between the two ranges);
                // the goal charges only once it need not move.
                let in_range = match self.walk_stop_sqr {
                    // `isWithinAttackRange(..., 0)` is `closerThan(range)`:
                    // strictly inside, so exactly at the range no charge.
                    Some(_) => sees && d2 < self.radius_sqr,
                    None => !needs_to_move,
                };
                if in_range {
                    self.state = Crossbow::Charging;
                    m.extra.flag = true;
                    m.extra.using_item = 0;
                    m.extra.using_off_hand = crossbow_off_hand(m);
                }
            }
            Crossbow::Charging => {
                // `LivingEntity.updateUsingItem` runs before the goals: the
                // item's `onUseTick` sees the ticks used before this one.
                let charge = charge_ticks(m);
                loading_sounds(
                    m,
                    m.extra.using_item,
                    charge,
                    &mut self.sounds_played,
                    cx.events,
                );
                // A mod may have set the use's ticks left to anything.
                m.extra.using_item = m.extra.using_item.saturating_add(1);
                if m.extra.using_item >= charge {
                    // `releaseUsingItem`: a crossbow is used on release, so
                    // `onUseTick` runs once more, now at the full charge.
                    loading_sounds(
                        m,
                        m.extra.using_item,
                        charge,
                        &mut self.sounds_played,
                        cx.events,
                    );
                    m.extra.using_item = 0;
                    m.extra.flag = false;
                    self.state = Crossbow::Charged;
                    let weapon = m
                        .extra
                        .slot_stack(crossbow_slot(m))
                        .cloned()
                        .unwrap_or_else(|| ItemStack::new("minecraft:crossbow", 1));
                    set_crossbow_charged(m, true);
                    // `onUseTick`'s end sound: its pitch from the level's
                    // random, the attack delay after it from the mob's.
                    let pitch = 1.0 / (cx.level.random().next_float() * 0.5 + 1.0) + 0.2;
                    cx.events.push(MobEvent::CrossbowLoad {
                        mob: m.id,
                        at: [m.position.x, m.position.y, m.position.z],
                        source: m.sound_source(),
                        pitch,
                        weapon,
                    });
                    self.attack_delay = 20 + m.random.next_int_bound(20).unwrap_or(0);
                }
            }
            Crossbow::Charged => {
                self.attack_delay -= 1;
                if self.attack_delay == 0 {
                    self.state = Crossbow::Ready;
                }
            }
            Crossbow::Ready => {
                if sees {
                    shoot_crossbow(m, who, cx);
                    self.state = Crossbow::Uncharged;
                    set_crossbow_charged(m, false);
                }
            }
        }
    }
}
/// `CrossbowItem.shootProjectile`'s aim offset: a third of the way up the
/// target (`Entity.getY(0.3333333333333333)`), lifted by a fifth of the
/// horizontal distance (`distanceToTarget * 0.2F`).
fn crossbow_aim_dy(start_y: f64, target_min_y: f64, target_max_y: f64, dist: f64) -> f64 {
    let third = target_min_y + (target_max_y - target_min_y) * 0.3333333333333333;
    third - start_y + dist * f64::from(0.2_f32)
}
/// `CrossbowAttackMob.performCrossbowAttack` at power 1.6: one arrow aimed a
/// third of the way up the target, lifted by a fifth of the distance.
fn shoot_crossbow(m: &mut Mob, who: Who, cx: &mut Cx) {
    let Some(t) = cx.w.target_info(who) else {
        return;
    };
    // CrossbowItem.shootAll on the weapon-holding hand: only the charged
    // projectile flies.
    let Some(ammo) = m
        .extra
        .slot_stack(crossbow_slot(m))
        .and_then(|s| s.data())
        .and_then(|d| d.charged.first().cloned())
    else {
        return;
    };
    let start = Vec3::new(m.position.x, m.eye_y() - f64::from(0.1_f32), m.position.z);
    let dx = t.position.x - m.position.x;
    let dz = t.position.z - m.position.z;
    let dist = (dx * dx + dz * dz).sqrt();
    let dy = crossbow_aim_dy(
        start.y,
        t.bounds.min_position().y,
        t.bounds.max_position().y,
        dist,
    );
    let mut p = Projectile::new(
        ProjectileKind::Arrow {
            base_damage: 2.0,
            critical: false,
            effect: None,
        },
        start,
        Some(Who::Mob(m.id)),
    );
    // The crossbow's own enchantments (Piercing above all) come from the
    // weapon hand, whichever hand holds it.
    p.set_bonus(super::gear::arrow_bonus_in(m, crossbow_gear_slot(m)));
    if let Some(state) = p.arrow.as_mut() {
        state.fired_from_weapon = m.extra.slot_stack(crossbow_slot(m)).cloned();
        if state.fired_from_weapon.is_some() {
            p.bonus.damage = 0.0;
        }
    }
    // rangedAttackUncertainty: 14 - 4 * difficulty.
    p.shoot_own(
        [dx, dy, dz],
        1.6,
        (14 - i32::from(cx.w.difficulty.id) * 4) as f32,
    );
    cx.events.push(MobEvent::CrossbowShot { ammo, arrow: p });
    // `CrossbowItem.shootProjectile`: `getShotPitch` is 1.0 for the first
    // projectile, with no draw, in the shooter's own sound source at its feet.
    cx.events.push(MobEvent::SourcedSound(
        "item.crossbow.shoot",
        m.sound_source(),
        [m.position.x, m.position.y, m.position.z],
        1.0,
        1.0,
    ));
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ArmPose {
    BowAndArrow,
    Spellcasting,
    Crossed,
    Celebrating,
    Neutral,
    Attacking,
    CrossbowHold,
    CrossbowCharge,
    Bow,
}
/// `Pillager` / `Vindicator.getArmPose`.
fn arm_pose(m: &Mob) -> ArmPose {
    match m.species() {
        Species::Pillager => {
            if m.extra.flag {
                ArmPose::CrossbowCharge
            } else if holding_crossbow(m) {
                ArmPose::CrossbowHold
            } else if m.ai.aggressive {
                ArmPose::Attacking
            } else {
                ArmPose::Neutral
            }
        }
        Species::Illusioner if m.extra.variant2 != 0 => ArmPose::Spellcasting,
        Species::Illusioner if m.ai.aggressive => ArmPose::Bow,
        Species::Illusioner => ArmPose::Crossed,
        Species::Evoker if m.extra.variant2 != 0 => ArmPose::Spellcasting,
        Species::Evoker if celebrating(m) => ArmPose::Celebrating,
        Species::Evoker => ArmPose::Crossed,
        _ => {
            if m.ai.aggressive {
                ArmPose::Attacking
            } else if celebrating(m) {
                ArmPose::Celebrating
            } else {
                ArmPose::Crossed
            }
        }
    }
}
fn celebrating(m: &Mob) -> bool {
    super::raider::state(m).is_some_and(|s| s.celebrating)
}
/// Whether the held item shows: vindicators only draw their axe when angry,
/// illusioners while casting or aggressive, and evokers only while casting
/// (`IllagerRenderer`'s variants gate their `ItemInHandLayer` the same way;
/// for an evoker, on `SpellcasterIllager.isCastingSpell`, the spell data
/// above 0).
pub fn shows_item(m: &Mob) -> bool {
    match m.species() {
        Species::Vindicator => m.ai.aggressive,
        Species::Illusioner => m.extra.variant2 != 0 || m.ai.aggressive,
        Species::Evoker => m.extra.variant2 != 0,
        _ => true,
    }
}
fn hide(p: &mut Poses, part: &str) {
    p.visible(part, false);
}
/// `IllagerModel.setupAnim`.
pub fn anim(m: &Mob, s: &State, p: &mut Poses) {
    anim_pose(m, s, p, arm_pose(m));
}
/// `IllagerModel.setupAnim` for a given arm pose.
pub fn anim_pose(m: &Mob, s: &State, p: &mut Poses, pose: ArmPose) {
    // IllagerModel hides the hat; the illusioner's renderer shows it.
    if m.species() != Species::Illusioner {
        hide(p, "hat");
    }
    let (hy, hx) = (s.y_rot.to_radians(), s.x_rot.to_radians());
    p.yrot("head", hy);
    p.xrot("head", hx);
    let (pos, sp) = (s.pos, s.speed);
    if m.extra.passenger {
        for arm in ["right_arm", "left_arm"] {
            p.xrot(arm, -PI / 5.0);
            p.yrot(arm, 0.0);
            p.zrot(arm, 0.0);
        }
        p.xrot("right_leg", -1.413_716_7);
        p.yrot("right_leg", PI / 10.0);
        p.zrot("right_leg", 0.078_539_82);
        p.xrot("left_leg", -1.413_716_7);
        p.yrot("left_leg", -PI / 10.0);
        p.zrot("left_leg", -0.078_539_82);
    } else {
        p.xrot("right_arm", (pos * 0.6662 + PI).mcos() * 2.0 * sp * 0.5);
        p.yrot("right_arm", 0.0);
        p.zrot("right_arm", 0.0);
        p.xrot("left_arm", (pos * 0.6662).mcos() * 2.0 * sp * 0.5);
        p.yrot("left_arm", 0.0);
        p.zrot("left_arm", 0.0);
        p.xrot("right_leg", (pos * 0.6662).mcos() * 1.4 * sp * 0.5);
        p.yrot("right_leg", 0.0);
        p.zrot("right_leg", 0.0);
        p.xrot("left_leg", (pos * 0.6662 + PI).mcos() * 1.4 * sp * 0.5);
        p.yrot("left_leg", 0.0);
        p.zrot("left_leg", 0.0);
    }
    match pose {
        ArmPose::Attacking => {
            if m.extra.main_hand_id().is_none() {
                // animateZombieArms + bobArms
                let swing = s.swing;
                let a = (swing * PI).msin();
                let b = ((1.0 - (1.0 - swing) * (1.0 - swing)) * PI).msin();
                p.zrot("right_arm", 0.0);
                p.zrot("left_arm", 0.0);
                p.yrot("right_arm", -(0.1 - a * 0.6));
                p.yrot("left_arm", 0.1 - a * 0.6);
                let x = -PI / 1.5;
                p.xrot("right_arm", x + a * 1.2 - b * 0.4);
                p.xrot("left_arm", x + a * 1.2 - b * 0.4);
            } else {
                // swingWeaponDown: the main arm swings down.
                let (main, off) = if m.main_arm_left() {
                    ("left_arm", "right_arm")
                } else {
                    ("right_arm", "left_arm")
                };
                let swing = s.swing;
                let a2 = (swing * PI).msin();
                let a = ((1.0 - (1.0 - swing) * (1.0 - swing)) * PI).msin();
                p.zrot("right_arm", 0.0);
                p.zrot("left_arm", 0.0);
                p.yrot("right_arm", PI / 20.0);
                p.yrot("left_arm", -PI / 20.0);
                p.xrot(
                    main,
                    -1.884_955_8 + (s.age * 0.09).mcos() * 0.15 + (a2 * 2.2 - a * 0.4),
                );
                p.xrot(
                    off,
                    -0.0 + (s.age * 0.19).mcos() * 0.5 + (a2 * 1.2 - a * 0.4),
                );
            }
            let bob = |p: &mut Poses, part: &str, sign: f32| {
                let v = p.get(part);
                v[5] += sign * ((s.age * 0.09).mcos() * 0.05 + 0.05);
                v[3] += sign * (s.age * 0.067).msin() * 0.05;
            };
            bob(p, "right_arm", 1.0);
            bob(p, "left_arm", -1.0);
        }
        ArmPose::Bow => {
            p.yrot("right_arm", -0.1 + hy);
            p.xrot("right_arm", -PI / 2.0 + hx);
            p.xrot("left_arm", -0.942_477_9 + hx);
            p.yrot("left_arm", hy - 0.4);
            p.zrot("left_arm", PI / 2.0);
        }
        ArmPose::CrossbowHold => {
            p.yrot("right_arm", -0.3 + hy);
            p.yrot("left_arm", 0.6 + hy);
            p.xrot("right_arm", -PI / 2.0 + hx + 0.1);
            p.xrot("left_arm", -1.5 + hx);
        }
        ArmPose::CrossbowCharge => {
            p.yrot("right_arm", -0.8);
            p.xrot("right_arm", -0.970_796_35);
            let charge = charge_ticks(m) as f32;
            let a = (m.extra.using_item as f32 + s.partial).clamp(0.0, charge) / charge;
            p.yrot("left_arm", 0.4 + (0.85 - 0.4) * a);
            p.xrot("left_arm", -0.970_796_35 + (-PI / 2.0 + 0.970_796_35) * a);
        }
        ArmPose::Spellcasting => {
            for (arm, x, z_rot) in [
                ("right_arm", -5.0, PI * 0.75),
                ("left_arm", 5.0, -PI * 0.75),
            ] {
                let v = p.get(arm);
                v[2] = 0.0;
                v[0] = x;
                v[3] = (s.age * 0.6662).mcos() * 0.25;
                v[4] = 0.0;
                v[5] = z_rot;
            }
        }
        ArmPose::Celebrating => {
            for (arm, x, z_rot) in [
                ("right_arm", -5.0, 2.670_354),
                ("left_arm", 5.0, -PI * 0.75),
            ] {
                let v = p.get(arm);
                v[2] = 0.0;
                v[0] = x;
                v[3] = (s.age * 0.6662).mcos() * 0.05;
                v[4] = 0.0;
                v[5] = z_rot;
            }
        }
        ArmPose::BowAndArrow => {
            p.yrot("right_arm", -0.1 + hy);
            p.xrot("right_arm", -PI / 2.0 + hx);
            p.xrot("left_arm", -0.942_477_9 + hx);
            p.yrot("left_arm", hy - 0.4);
            p.zrot("left_arm", PI / 2.0);
        }
        ArmPose::Crossed | ArmPose::Neutral => {}
    }
    if pose == ArmPose::Crossed {
        hide(p, "left_arm");
        hide(p, "right_arm");
    } else {
        hide(p, "arms");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mobs::Species;
    use crate::mobs::sensor_scan_tests::kind;
    use std::sync::Arc;

    fn evoker(spell: u8) -> Mob {
        let mut kind = kind();
        let k = Arc::make_mut(&mut kind);
        k.id = "minecraft:evoker".into();
        k.species = Species::Evoker;
        let mut m = Mob::new(1, kind, Vec3::new(10.0, 64.0, -5.0), 0.0);
        m.extra.variant2 = spell;
        m.body_yaw = 90.0;
        m.age = 7;
        m
    }

    /// `SpellcasterIllager.tick`: two coloured particles at the hands while a
    /// spell is cast, none otherwise; the colours are `IllagerSpell.spellColor`.
    #[test]
    fn a_casting_evoker_has_a_particle_in_each_hand() {
        let mut events = Vec::new();
        cast_particles(&evoker(0), &mut events);
        assert!(events.is_empty());
        for (id, want) in [
            (1, [0.7, 0.7, 0.8]),
            (2, [0.4, 0.3, 0.35]),
            (3, [0.7, 0.5, 0.2]),
            (4, [0.3, 0.3, 0.8]),
            (5, [0.1, 0.1, 0.2]),
        ] {
            events.clear();
            cast_particles(&evoker(id), &mut events);
            assert_eq!(events.len(), 2);
            let hands: Vec<([f64; 3], [f32; 3])> = events
                .iter()
                .map(|e| match e {
                    MobEvent::ParticleColored { at, color } => (*at, *color),
                    _ => panic!("not a coloured particle"),
                })
                .collect();
            assert_eq!(hands[0].1, want);
            assert_eq!(hands[1].1, want);
            // Both at y + 1.8, mirrored about the mob, 0.6 away.
            assert!((hands[0].0[1] - 65.8).abs() < 1e-9);
            assert!((hands[0].0[0] + hands[1].0[0] - 20.0).abs() < 1e-9);
            assert!((hands[0].0[2] + hands[1].0[2] + 10.0).abs() < 1e-9);
            let (dx, dz) = (hands[0].0[0] - 10.0, hands[0].0[2] + 5.0);
            assert!((dx.hypot(dz) - 0.6).abs() < 1e-6);
        }
    }

    /// `EvokerRenderer`'s `ItemInHandLayer` submits the held item only while
    /// `isCastingSpell` (the casting data above 0): an equipped evoker at
    /// rest shows empty hands.
    #[test]
    fn an_evoker_shows_its_item_only_while_casting() {
        assert!(!shows_item(&evoker(0)));
        assert!(shows_item(&evoker(2)));
    }

    /// `CrossbowItem.shootProjectile`: `distanceToTarget * 0.2F` widens the
    /// float (at 16 blocks the lift is 3.200000047683716, not 3.2), and the
    /// aim point is `getY(0.3333333333333333)`, a multiply, not a divide.
    #[test]
    fn crossbow_aim_matches_vanilla_widening() {
        let lift = crossbow_aim_dy(0.0, 0.0, 0.0, 16.0);
        assert_eq!(lift.to_bits(), 0x4009_9999_a000_0000);
        assert_eq!(lift, 3.200000047683716);
        // Height 0.01: vanilla's multiply by 0.3333333333333333 lands one ulp
        // below the division by 3.
        let third = crossbow_aim_dy(0.0, 0.0, 0.01, 0.0);
        assert_eq!(third.to_bits(), 0x3f6b_4e81_b4e8_1b4e);
    }

    #[test]
    #[ignore = "daily"]
    fn spellcasters_remember_an_unseen_player() {
        use crate::mobs::world::{test_player, with_test_world};
        let ran = with_test_world(&[], |w, types| {
            let mut w = w.clone();
            w.player = Some(test_player(Vec3::new(3.5, 64.0, 0.5)));
            for name in [
                "minecraft:evoker",
                "minecraft:illusioner",
                "minecraft:pillager",
            ] {
                let kind = Arc::new(types.types[name].clone());
                let mut mob = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
                let mut goals = std::mem::take(&mut mob.ai.targets);
                let mut events = Vec::new();
                let mut test_level = crate::health::TestLevel::new(0);
                let mut cx = Cx {
                    w: &w,
                    level: &mut test_level.level(),
                    events: &mut events,
                };
                for _ in 0..100 {
                    mob.ai.seen_cache.clear();
                    goals.tick(&mut mob, &mut cx);
                    if mob.ai.target.is_some() {
                        break;
                    }
                }
                assert_eq!(mob.ai.target, Some(Who::Player), "{name} acquired player");
                let limit = if name == "minecraft:pillager" {
                    30
                } else {
                    150
                };
                for _ in 0..limit {
                    mob.ai.seen_cache = vec![(Who::Player, false)];
                    goals.tick(&mut mob, &mut cx);
                    assert_eq!(mob.ai.target, Some(Who::Player), "{name} lost player early");
                }
                mob.ai.seen_cache = vec![(Who::Player, false)];
                goals.tick(&mut mob, &mut cx);
                assert_eq!(mob.ai.target, None, "{name} should forget player");
            }
        });
        // Without the vanilla data under .local/horizon-client the world
        // cannot be built: the test has nothing to check.
        assert!(ran, "vanilla data is missing");
    }

    fn pillager() -> Mob {
        let mut kind = kind();
        let k = Arc::make_mut(&mut kind);
        k.id = "minecraft:pillager".into();
        k.species = Species::Pillager;
        Mob::new(1, kind, Vec3::ZERO, 0.0)
    }

    /// `CrossbowItem.setCharged`: the arrow lives in the stack's components,
    /// and the model draws whatever the stack carries.
    #[test]
    fn a_charged_crossbow_carries_its_arrow() {
        let mut m = pillager();
        m.extra
            .set_main_hand_stack(Some(ItemStack::new("minecraft:crossbow", 1)));
        set_crossbow_charged(&mut m, true);
        let stack = m.extra.main_hand_stack().unwrap();
        let charged = &stack.data().unwrap().charged;
        assert_eq!(charged.len(), 1);
        assert_eq!(&*charged[0].item, "minecraft:arrow");
        set_crossbow_charged(&mut m, false);
        assert!(
            m.extra
                .main_hand_stack()
                .unwrap()
                .data()
                .unwrap()
                .charged
                .is_empty()
        );
    }

    /// `RangedCrossbowAttackGoal` plays nothing itself: the item's
    /// `CrossbowItem.onUseTick` plays the start and middle sounds on Players
    /// at volume 0.5 and pitch 1 when the charge is 20 % and 50 % done
    /// (Quick Charge has its own start sound and no middle one), and the
    /// load and the shot (`shootProjectile`, pitch 1 for one arrow) on the
    /// mob's own Hostile source.
    #[test]
    #[ignore = "daily"]
    fn a_pillager_s_crossbow_sounds_like_the_item_as_it_charges_and_fires() {
        use crate::mobs::world::{test_player, with_test_world};
        use mod_api::SoundSource::{Hostile, Players};
        // (Quick Charge level, charge ticks, sounds by tick of the charge).
        let cases: [(u32, i32, Vec<(i32, &str)>); 2] = [
            (
                0,
                25,
                vec![
                    (6, "item.crossbow.loading_start"),
                    (14, "item.crossbow.loading_middle"),
                ],
            ),
            (3, 10, vec![(3, "item.crossbow.quick_charge_3")]),
        ];
        let ran = with_test_world(&[], |w, types| {
            let mut w = w.clone();
            w.player = Some(test_player(Vec3::new(4.5, 64.0, 0.5)));
            for (quick_charge, charge, want) in &cases {
                let kind = Arc::new(types.types["minecraft:pillager"].clone());
                let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
                m.extra
                    .set_main_hand_stack(Some(ItemStack::new("minecraft:crossbow", 1)));
                if *quick_charge > 0 {
                    crate::mobs::gear::set(
                        &mut m,
                        crate::mobs::gear::MAIN,
                        vec![("minecraft:quick_charge".into(), *quick_charge)],
                    );
                }
                m.ai.target = Some(Who::Player);
                let mut goal = CrossbowAttack::new(1.0, 8.0);
                let mut test_level = crate::health::TestLevel::new(0);
                let mut events = Vec::new();
                let mut charging_tick = 0;
                let mut heard = Vec::new();
                let mut loaded = None;
                let mut shot = None;
                for _ in 0..200 {
                    m.ai.seen_cache = vec![(Who::Player, true)];
                    let was_charging = goal.state == Crossbow::Charging;
                    events.clear();
                    goal.tick(
                        &mut m,
                        &mut Cx {
                            w: &w,
                            level: &mut test_level.level(),
                            events: &mut events,
                        },
                    );
                    if was_charging {
                        charging_tick += 1;
                    }
                    for e in events.drain(..) {
                        match e {
                            MobEvent::SourcedSound(s, source, _, volume, pitch)
                                if s.starts_with("item.crossbow.loading_")
                                    || s.starts_with("item.crossbow.quick_charge") =>
                            {
                                assert_eq!((source, volume, pitch), (Players, 0.5, 1.0), "{s}");
                                heard.push((charging_tick, s));
                            }
                            MobEvent::SourcedSound("item.crossbow.shoot", source, _, _, pitch) => {
                                shot = Some((source, pitch));
                            }
                            MobEvent::Sound(s, ..) if s.starts_with("item.crossbow") => {
                                panic!("{s} without the item's source")
                            }
                            MobEvent::CrossbowLoad { source, .. } => {
                                loaded = Some((charging_tick, source));
                            }
                            _ => {}
                        }
                    }
                    if shot.is_some() {
                        break;
                    }
                }
                assert_eq!(&heard, want, "quick charge {quick_charge}");
                assert_eq!(
                    loaded,
                    Some((*charge, Hostile)),
                    "quick charge {quick_charge}"
                );
                assert_eq!(shot, Some((Hostile, 1.0)), "quick charge {quick_charge}");
            }
        });
        assert!(ran, "vanilla data is missing");
    }

    /// `ProjectileUtil.getWeaponHoldingHand`: a crossbow in the off hand (the
    /// main hand holding something else) is charged there, and the main hand
    /// keeps its item; with crossbows in both hands the main hand is the
    /// weapon hand.
    #[test]
    fn an_offhand_crossbow_is_the_weapon_hand() {
        let off = horizon_items::equipment::OFFHAND;
        let charged = |m: &Mob, slot: usize| {
            m.extra
                .slot_stack(slot)
                .and_then(|s| s.data())
                .map_or(0, |d| d.charged.len())
        };
        let mut m = pillager();
        m.extra
            .set_main_hand_stack(Some(ItemStack::new("minecraft:iron_sword", 1)));
        m.extra
            .set_slot_stack(off, Some(ItemStack::new("minecraft:crossbow", 1)));
        assert!(holding_crossbow(&m));
        assert_eq!(arm_pose(&m), ArmPose::CrossbowHold);
        set_crossbow_charged(&mut m, true);
        assert_eq!(charged(&m, off), 1, "the off-hand crossbow took the arrow");
        assert_eq!(
            &*m.extra.main_hand_stack().unwrap().item,
            "minecraft:iron_sword"
        );
        set_crossbow_charged(&mut m, false);
        assert_eq!(charged(&m, off), 0);
        m.extra
            .set_main_hand_stack(Some(ItemStack::new("minecraft:crossbow", 1)));
        set_crossbow_charged(&mut m, true);
        assert_eq!(
            charged(&m, horizon_items::equipment::MAINHAND),
            1,
            "both hands loaded: the main hand charges"
        );
        assert_eq!(charged(&m, off), 0);
    }

    /// A pillager whose crossbow sits in its off hand enters the crossbow
    /// goal and fires from it: the shot's weapon is the off-hand crossbow,
    /// its Piercing comes from that hand, and firing leaves the arrow with
    /// the crossbow, not the main hand.
    #[test]
    #[ignore = "daily"]
    fn an_offhand_crossbow_pillager_enters_the_goal_and_shoots() {
        use crate::mobs::world::{test_player, with_test_world};
        let ran = with_test_world(&[], |w, types| {
            let mut w = w.clone();
            w.player = Some(test_player(Vec3::new(4.5, 64.0, 0.5)));
            let kind = Arc::new(types.types["minecraft:pillager"].clone());
            let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
            m.extra
                .set_main_hand_stack(Some(ItemStack::new("minecraft:iron_sword", 1)));
            m.extra.set_slot_stack(
                horizon_items::equipment::OFFHAND,
                Some(ItemStack::new("minecraft:crossbow", 1)),
            );
            crate::mobs::gear::upgrade(&mut m, crate::mobs::gear::OFF, "minecraft:piercing", 2);
            m.ai.target = Some(Who::Player);
            let mut goal = CrossbowAttack::new(1.0, 8.0);
            let mut test_level = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            assert!(
                goal.can_use(
                    &mut m,
                    &mut Cx {
                        w: &w,
                        level: &mut test_level.level(),
                        events: &mut events,
                    },
                ),
                "off-hand crossbow starts the goal"
            );
            let mut fired_from = None;
            let mut pierce = None;
            for _ in 0..300 {
                m.ai.seen_cache = vec![(Who::Player, true)];
                events.clear();
                goal.tick(
                    &mut m,
                    &mut Cx {
                        w: &w,
                        level: &mut test_level.level(),
                        events: &mut events,
                    },
                );
                if let Some(MobEvent::CrossbowShot { arrow, .. }) = events
                    .iter()
                    .find(|e| matches!(e, MobEvent::CrossbowShot { .. }))
                {
                    fired_from = arrow
                        .arrow
                        .as_ref()
                        .and_then(|a| a.fired_from_weapon.as_ref().map(|s| s.item.clone()));
                    pierce = Some(arrow.bonus.pierce);
                    break;
                }
            }
            assert_eq!(
                fired_from.as_deref(),
                Some("minecraft:crossbow"),
                "the shot came from the off-hand crossbow"
            );
            assert_eq!(pierce, Some(2), "Piercing reads the off-hand crossbow");
            let off_stack = m
                .extra
                .slot_stack(horizon_items::equipment::OFFHAND)
                .unwrap();
            assert!(
                off_stack.data().is_none_or(|d| d.charged.is_empty()),
                "firing spent the loaded arrow"
            );
            assert_eq!(
                &*m.extra.main_hand_stack().unwrap().item,
                "minecraft:iron_sword",
                "the main hand kept its sword"
            );
        });
        assert!(ran, "vanilla data is missing");
    }

    /// A piglin's fight activity pairs the brain `CrossbowAttack`
    /// behaviour with `SetWalkTargetFromAttackTargetIfTargetOutOfReach`:
    /// it starts charging within the crossbow's range (8) while the walk
    /// target still stands, and the walk stops one block inside that
    /// (`isWithinAttackRange` margin 1), so seven and a half blocks out it
    /// charges and walks, and six blocks out it stands charging. Vanilla's
    /// `closerThan` is strict at both ends: exactly eight blocks out does
    /// not charge, and exactly seven still walks (the navigation path is
    /// still set) — the walk stops only strictly inside seven.
    #[test]
    #[ignore = "daily"]
    fn the_piglin_crossbow_charges_while_walking_in_and_stops_at_seven_blocks() {
        use crate::mobs::world::{test_player, with_built_test_world};
        let build = |world: &mut crate::world::World,
                     registry: &horizon_world::registry::BlockRegistry| {
            let stone = registry.default_state("minecraft:stone").unwrap();
            for cx in -1..2 {
                for cz in -1..2 {
                    world
                        .chunks
                        .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
                }
            }
            for bx in -4..16 {
                for bz in -4..5 {
                    world.set(bx, 63, bz, stone).unwrap();
                }
            }
        };
        let ran = with_built_test_world(&[], build, |w, types| {
            let kind = Arc::new(types.types["minecraft:piglin"].clone());
            let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
            m.on_ground = true;
            m.extra
                .set_main_hand_stack(Some(ItemStack::new("minecraft:crossbow", 1)));
            m.ai.target = Some(Who::Player);
            let mut goal = crossbow_goal(1.0, 8.0);
            let mut test_level = crate::health::TestLevel::new(0);
            // Exactly eight blocks out: `closerThan(8)` is false, so no
            // charge yet, but the walk target stands — a navigation path
            // to the player is taken. (This first tick is the one that
            // calls `nav_move_to_entity`.)
            let mut w = w.clone();
            w.player = Some(test_player(Vec3::new(8.5, 64.0, 0.5)));
            m.ai.seen_cache = vec![(Who::Player, true)];
            let mut events = Vec::new();
            goal.tick(
                &mut m,
                &mut Cx {
                    w: &w,
                    level: &mut test_level.level(),
                    events: &mut events,
                },
            );
            assert_eq!(
                goal.state,
                Crossbow::Uncharged,
                "exactly eight blocks is not closerThan(8): no charge"
            );
            assert!(
                m.ai.nav.path.is_some(),
                "the walk target stands at eight blocks"
            );
            // Seven and a half blocks out: inside the charge range, outside
            // the walk-stop range.
            let mut w = w.clone();
            w.player = Some(test_player(Vec3::new(8.0, 64.0, 0.5)));
            m.ai.seen_cache = vec![(Who::Player, true)];
            goal.tick(
                &mut m,
                &mut Cx {
                    w: &w,
                    level: &mut test_level.level(),
                    events: &mut events,
                },
            );
            assert_eq!(
                goal.state,
                Crossbow::Charging,
                "charging starts at 7.5 blocks"
            );
            assert!(m.ai.nav.path.is_some(), "the walk target still stands");
            // Exactly seven blocks out: `closerThan(7)` is false, so the
            // walk target still stands (stopping it would clear the path).
            let mut w = w.clone();
            w.player = Some(test_player(Vec3::new(7.5, 64.0, 0.5)));
            m.ai.seen_cache = vec![(Who::Player, true)];
            let mut events = Vec::new();
            goal.tick(
                &mut m,
                &mut Cx {
                    w: &w,
                    level: &mut test_level.level(),
                    events: &mut events,
                },
            );
            assert_eq!(goal.state, Crossbow::Charging, "still charging");
            assert!(
                m.ai.nav.path.is_some(),
                "exactly seven blocks is not closerThan(7): the walk stands"
            );
            // Six blocks out: the walk stops (the goal rests it), charging
            // goes on.
            let mut w = w.clone();
            w.player = Some(test_player(Vec3::new(6.5, 64.0, 0.5)));
            m.ai.seen_cache = vec![(Who::Player, true)];
            let mut events = Vec::new();
            goal.tick(
                &mut m,
                &mut Cx {
                    w: &w,
                    level: &mut test_level.level(),
                    events: &mut events,
                },
            );
            assert_eq!(goal.state, Crossbow::Charging, "still charging");
            assert!(
                m.ai.nav.path.is_none(),
                "the walk stopped inside seven blocks"
            );
        });
        assert!(ran, "vanilla data is missing");
    }

    /// A shot crossbow keeps its stack; only the loaded arrow goes.
    #[test]
    fn charging_leaves_anything_but_a_crossbow_alone() {
        let mut m = pillager();
        m.extra
            .set_main_hand_stack(Some(ItemStack::new("minecraft:iron_sword", 1)));
        set_crossbow_charged(&mut m, true);
        assert!(
            m.extra
                .main_hand_stack()
                .unwrap()
                .data()
                .is_none_or(|d| d.charged.is_empty())
        );
        assert!(
            m.extra
                .slot_stack(horizon_items::equipment::OFFHAND)
                .is_none(),
            "the empty off hand stays empty"
        );
    }
    /// `EvokerAttackSpellGoal.createSpellEntity` asks the block below for a
    /// sturdy up face, not for a full cube. Soul sand is 14/16 high and still
    /// supports a fang, which a full-collision test drops into the block.
    #[test]
    #[ignore = "daily"]
    fn a_fang_stands_on_a_soul_sand_floor() {
        let build = |world: &mut crate::world::World,
                     registry: &horizon_world::registry::BlockRegistry| {
            let stone = registry.default_state("minecraft:stone").unwrap();
            let soul_sand = registry.default_state("minecraft:soul_sand").unwrap();
            for cx in -1..1 {
                for cz in -1..1 {
                    world
                        .chunks
                        .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
                }
            }
            for x in -4..4 {
                for z in -4..4 {
                    world.set(x, 63, z, stone).unwrap();
                }
            }
            world.set(0, 64, 0, soul_sand).unwrap();
        };
        let ran = crate::mobs::world::with_built_test_world(&[], build, |w, _| {
            // An evoker standing on the soul sand has its feet at 64.875, so
            // the cast asks for a floor from 65 down: the soul sand at 64 is
            // the first sturdy block and the fang sits at 65.
            assert_eq!(fang_floor(w, 0.5, 0.5, 64.0, 65.875), Some(65.0));
        });
        assert!(ran, "vanilla data is missing");
    }

    /// `Vindicator.setCustomName` latches `isJohnny` the first time the name is
    /// `Johnny`, and nothing clears it: the Johnny goal keeps attacking every
    /// living entity after the mob is renamed, and `addAdditionalSaveData`
    /// saves the flag (only when set) so a reload keeps it. Horizon read the live name each
    /// tick and saved no flag, so a renamed vindicator stopped, and a reloaded
    /// one that was named Johnny but is now Bob never started.
    #[test]
    fn a_vindicator_that_was_named_johnny_stays_johnny() {
        use horizon_core::nbt::Tag;
        let mut m = Mob::new(
            1,
            {
                let mut kind = kind();
                let k = Arc::make_mut(&mut kind);
                k.id = "minecraft:vindicator".into();
                k.species = Species::Vindicator;
                kind
            },
            Vec3::new(0.5, 64.0, 0.5),
            0.0,
        );
        assert_eq!(i8::from(m.extra.johnny), 0, "a vindicator with no name");
        m.custom_name = Some("Bob".into());
        vindicator_server_ai_step(&mut m);
        assert_eq!(i8::from(m.extra.johnny), 0, "another name is no Johnny");
        m.custom_name = Some("Johnny".into());
        vindicator_server_ai_step(&mut m);
        assert_eq!(i8::from(m.extra.johnny), 1, "the name sets the latch");
        // Renamed, it stays Johnny: `setCustomName` only ever sets the flag.
        m.custom_name = Some("Bob".into());
        vindicator_server_ai_step(&mut m);
        assert_eq!(
            i8::from(m.extra.johnny),
            1,
            "a rename does not clear the latch"
        );
        // `Vindicator.addAdditionalSaveData` writes the flag, false or true.
        let types = [("minecraft:vindicator".into(), m.kind.clone())].into();
        let saved = crate::entity_nbt::mob_to_nbt(&m, [0; 4], None, None, |_| None);
        assert_eq!(saved.get("Johnny"), Some(&Tag::Byte(1)));
        let back = crate::entity_nbt::mob_from_nbt(&saved, &types, 2, None).unwrap();
        assert_eq!(i8::from(back.extra.johnny), 1, "the reloaded flag");
        // `readAdditionalSaveData`: `Johnny` absent is false, whatever the name
        // in the compound is.
        let mut silent = Tag::compound([
            ("id", Tag::String("minecraft:vindicator".into())),
            (
                "Pos",
                Tag::List(vec![
                    Tag::Double(0.5_f64.to_bits()),
                    Tag::Double(64.0_f64.to_bits()),
                    Tag::Double(0.5_f64.to_bits()),
                ]),
            ),
            ("CustomName", Tag::String("Johnny".into())),
        ]);
        let loaded = crate::entity_nbt::mob_from_nbt(&silent, &types, 3, None).unwrap();
        assert_eq!(i8::from(loaded.extra.johnny), 0, "a save without the flag");
        // `addAdditionalSaveData` writes nothing for a vindicator that is not
        // Johnny, even over a compound that still carries `Johnny: 0b`.
        if let Tag::Compound(c) = &mut silent {
            c.insert("Johnny".into(), Tag::Byte(0));
        }
        let saved = crate::entity_nbt::mob_to_nbt(&loaded, [0; 4], Some(&silent), None, |_| None);
        assert_eq!(saved.get("Johnny"), None);
    }
    /// `EvokerWololoSpellGoal` finds blue sheep with
    /// `TargetingConditions.forNonCombat().range(16)`: an invisible sheep at
    /// five blocks is out of range, one at two blocks is not.
    #[test]
    #[ignore = "daily"]
    fn an_invisible_blue_sheep_is_not_wololoed_from_five_blocks() {
        use crate::mobs::world::with_test_world;
        let mut outcomes = Vec::new();
        if !with_test_world(&[], |w, _| {
            for invisible in [false, true] {
                let mut world = w.clone();
                world.mob_griefing = true;
                let mut sheep_kind = (*kind()).clone();
                sheep_kind.species = Species::Sheep;
                let mut sheep = Mob::new(2, Arc::new(sheep_kind), Vec3::new(5.5, 64.0, 0.5), 0.0);
                sheep.extra.color = 11;
                if invisible {
                    sheep.add_effect("minecraft:invisibility", 200, 0);
                }
                let seen = [sheep.seen(None, &crate::items::Items::empty())];
                let world = crate::mobs::MobWorld {
                    others: &seen,
                    ..world
                };
                let mut m = evoker(0);
                m.position = Vec3::new(0.5, 64.0, 0.5);
                m.ai.goals.add(6, UseSpell::new(Spell::Wololo));
                let mut lr = crate::health::TestLevel::new(0);
                let mut events = Vec::new();
                let mut cx = Cx {
                    w: &world,
                    level: &mut lr.level(),
                    events: &mut events,
                };
                let mut goals = std::mem::take(&mut m.ai.goals);
                goals.tick(&mut m, &mut cx);
                outcomes.push(goals.is_running("UseSpell"));
                m.ai.goals = goals;
            }
        }) {
            return;
        }
        assert_eq!(
            outcomes,
            vec![true, false],
            "a visible sheep is chosen at five; an invisible one is not"
        );
    }
    /// The same `TargetingConditions.forNonCombat().range(16)` against the
    /// `invisible` entity flag rather than the effect: `getVisibilityPercent`
    /// reads the flag, so a flagged sheep at fourteen blocks is out of range
    /// (0.07 of 16, floored to 2) while a visible one is picked.
    #[test]
    #[ignore = "daily"]
    fn a_flagged_invisible_blue_sheep_is_not_wololoed_from_fourteen_blocks() {
        use crate::mobs::world::with_test_world;
        let mut outcomes = Vec::new();
        if !with_test_world(&[], |w, _| {
            for invisible in [false, true] {
                let mut world = w.clone();
                world.mob_griefing = true;
                let mut sheep_kind = (*kind()).clone();
                sheep_kind.species = Species::Sheep;
                let mut sheep = Mob::new(2, Arc::new(sheep_kind), Vec3::new(14.5, 64.0, 0.5), 0.0);
                sheep.extra.color = 11;
                sheep.invisible = invisible;
                let seen = [sheep.seen(None, &crate::items::Items::empty())];
                let world = crate::mobs::MobWorld {
                    others: &seen,
                    ..world
                };
                let mut m = evoker(0);
                m.position = Vec3::new(0.5, 64.0, 0.5);
                m.ai.goals.add(6, UseSpell::new(Spell::Wololo));
                let mut test_level = crate::health::TestLevel::new(0);
                let mut events = Vec::new();
                let mut cx = Cx {
                    w: &world,
                    level: &mut test_level.level(),
                    events: &mut events,
                };
                let mut goals = std::mem::take(&mut m.ai.goals);
                goals.tick(&mut m, &mut cx);
                outcomes.push(goals.is_running("UseSpell"));
                m.ai.goals = goals;
            }
        }) {
            return;
        }
        assert_eq!(
            outcomes,
            vec![true, false],
            "a visible sheep is chosen at fourteen; a flagged invisible one is not"
        );
    }
}

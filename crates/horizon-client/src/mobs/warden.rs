//! The warden (`Warden`, `AngerManagement`): anger kept per entity,
//! vibration listening, the sonic boom and melee attack, the heartbeat and
//! tendril animations, the model and its emissive layers. Its brain
//! (`WardenAi`) is in `warden_brain`.
use super::{
    Damage, Mob, MobEvent, MobWorld, Species, TargetChange, Who,
    anim::{Poses, State},
    keyframes::Animation,
    path::PathType,
    warden_brain::{self, Brain},
};
use crate::health::{Attack, DamageLevel};
use crate::sculk::{self, Context, Info};
use horizon_core::geometry::{Vec3, border::BorderGeometry, trig::Mth};
use horizon_protocol::entity_data::PositionSource;
use std::{
    collections::{BTreeMap, HashMap},
    f32::consts::PI,
};

pub const EMERGE_DURATION: i64 = warden_brain::EMERGE_DURATION as i64;
pub const DIGGING_COOLDOWN: i64 = warden_brain::DIGGING_COOLDOWN;
const DEFAULT_ANGER: i32 = 35;
const PROJECTILE_ANGER: i32 = 10;
const ON_HURT_ANGER_BOOST: i32 = 20;
const MAX_ANGER: i32 = 150;
const DARKNESS_RADIUS: f64 = 20.0;
/// Darkness lasts 260 ticks and is renewed within the last 200.
pub const DARKNESS_DURATION: i32 = 260;
pub const DARKNESS_REAPPLY: i32 = 200;

// AnimState keyframe slots.
pub const ROAR: usize = 0;
pub const SNIFF: usize = 1;
pub const EMERGE: usize = 2;
pub const DIGGING: usize = 3;
pub const ATTACK: usize = 4;
pub const SONIC_BOOM: usize = 5;
// AnimState values: tendril and heart animation (ticks, 10 at the start).
pub const TENDRIL: usize = 0;
pub const HEART: usize = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Pose {
    #[default]
    Standing,
    Emerging,
    Digging,
    Roaring,
    Sniffing,
}
impl Pose {
    fn code(self) -> i32 {
        match self {
            Self::Standing => 0,
            Self::Emerging => 1,
            Self::Digging => 2,
            Self::Roaring => 3,
            Self::Sniffing => 4,
        }
    }
    fn from_code(code: i32) -> Self {
        match code {
            1 => Self::Emerging,
            2 => Self::Digging,
            3 => Self::Roaring,
            4 => Self::Sniffing,
            _ => Self::Standing,
        }
    }
}
/// `Pose.id` of the poses a warden takes (`sync::pose_id`).
pub fn pose_id(m: &Mob) -> u8 {
    match pose(m) {
        Pose::Standing => 0,
        Pose::Roaring => 11,
        Pose::Sniffing => 12,
        Pose::Emerging => 13,
        Pose::Digging => 14,
    }
}
/// `Entity.onSyncedDataUpdated(DATA_POSE)` on a client.
pub(super) fn set_pose_id(m: &mut Mob, id: u8) {
    set_pose(
        m,
        match id {
            11 => Pose::Roaring,
            12 => Pose::Sniffing,
            13 => Pose::Emerging,
            14 => Pose::Digging,
            _ => Pose::Standing,
        },
    );
}
/// The warden's pose (kept in `Extra.counter` so it can be read while the
/// brain is being ticked).
pub fn pose(m: &Mob) -> Pose {
    Pose::from_code(m.extra.counter)
}
pub fn digging_or_emerging(m: &Mob) -> bool {
    matches!(pose(m), Pose::Digging | Pose::Emerging)
}
/// `Entity.setPose`, with `onSyncedDataUpdated` starting the keyframes.
pub(super) fn set_pose(m: &mut Mob, new: Pose) {
    if pose(m) == new {
        return;
    }
    m.extra.counter = new.code();
    let age = m.age as f32;
    match new {
        Pose::Emerging => m.anim.states[EMERGE].start(age),
        Pose::Digging => m.anim.states[DIGGING].start(age),
        Pose::Roaring => m.anim.states[ROAR].start(age),
        Pose::Sniffing => m.anim.states[SNIFF].start(age),
        Pose::Standing => {}
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AngerLevel {
    Calm,
    Agitated,
    Angry,
}
impl AngerLevel {
    pub fn by_anger(anger: i32) -> Self {
        if anger >= 80 {
            Self::Angry
        } else if anger >= 40 {
            Self::Agitated
        } else {
            Self::Calm
        }
    }
    pub fn minimum(self) -> i32 {
        match self {
            Self::Calm => 0,
            Self::Agitated => 40,
            Self::Angry => 80,
        }
    }
    pub fn is_angry(self) -> bool {
        self == Self::Angry
    }
    pub fn ambient_sound(self) -> &'static str {
        match self {
            Self::Calm => "entity.warden.ambient",
            Self::Agitated => "entity.warden.agitated",
            Self::Angry => "entity.warden.angry",
        }
    }
    pub fn listening_sound(self) -> &'static str {
        match self {
            Self::Calm => "entity.warden.listening",
            _ => "entity.warden.listening_angry",
        }
    }
}

/// `AngerManagement`: anger per suspect, highest first.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AngerManagement {
    suspects: Vec<Who>,
    anger: HashMap<Who, i32>,
    /// The player occupying the live suspect slot: `Who::Player` alone does
    /// not say which one the warden is angry at.
    player: Option<[i32; 4]>,
    /// A hit or the periodic anger tick bound the LAN player selector.
    hurt_player: Option<[i32; 4]>,
    /// `angerByUuid`: the suspects that are not in the level, kept by UUID so
    /// their anger goes on calming down while they are away and finds them
    /// again when they come back. `Who` cannot carry one of those (its mobs are
    /// live ids), which is why a save writes this half as UUIDs.
    unloaded: BTreeMap<[i32; 4], i32>,
    /// `conversionDelay`: the anger ticks left before `unloaded` is looked up
    /// in the level again. Vanilla draws the first value from a thread-local
    /// `RandomSource` (0..=2 ticks); a fresh anger starts at 0 here, the fastest
    /// of those, since the mob layer has no such stream and drawing from the
    /// mob's own random would shift that stream's parity.
    conversion_delay: i32,
    highest: i32,
}
/// `AngerManagement.CONVERSION_DELAY`: anger ticks between two lookups of the
/// suspects that are away.
const CONVERSION_DELAY: i32 = 2;
impl AngerManagement {
    /// `new AngerManagement(filter, List<Pair<UUID, Integer>>)`: a saved anger
    /// starts with every suspect in the UUID map. The live map fills up again as
    /// the ticks find them in the level (`convertFromUuids`).
    pub fn from_saved(pairs: impl IntoIterator<Item = ([i32; 4], i32)>) -> Self {
        Self {
            unloaded: pairs.into_iter().collect(),
            ..Self::default()
        }
    }
    /// The suspects that are not in the level, by UUID, angriest first: what a
    /// save writes after the loaded ones (`createUuidAngerPairs` lists the
    /// suspects, then this map).
    pub fn unloaded(&self) -> impl Iterator<Item = ([i32; 4], i32)> + '_ {
        let mut pairs: Vec<([i32; 4], i32)> = self.unloaded.iter().map(|(u, a)| (*u, *a)).collect();
        pairs.sort_by_key(|(_, anger)| std::cmp::Reverse(*anger));
        pairs.into_iter()
    }
    /// One anger tick (`Warden.customServerAiStep` runs it every 20 game
    /// ticks): the UUIDs that are due are looked up in the level, then every
    /// suspect calms by one - the ones that are away, then the ones in the
    /// level, whose invalid are forgotten. `by_uuid` is `Level.getEntity(uuid)`
    /// as a `Who` (`Game::who_by_uuid`); a world that cannot answer resolves
    /// nothing, so those suspects stay away for another tick.
    pub fn tick(&mut self, valid: impl Fn(Who) -> bool, by_uuid: impl Fn([i32; 4]) -> Option<Who>) {
        self.conversion_delay -= 1;
        if self.conversion_delay <= 0 {
            self.convert_from_uuids(by_uuid);
            self.conversion_delay = CONVERSION_DELAY;
        }
        self.unloaded.retain(|_, anger| {
            if *anger <= 1 {
                return false;
            }
            *anger -= 1;
            true
        });
        let mut dropped = Vec::new();
        for (who, anger) in self.anger.iter_mut() {
            if *anger > 1 && valid(*who) {
                *anger -= 1;
            } else {
                dropped.push(*who);
            }
        }
        for who in dropped {
            self.anger.remove(&who);
            self.suspects.retain(|s| *s != who);
        }
        self.sort_and_update_highest();
    }
    /// `AngerManagement.convertFromUuids`: a suspect that is back in the level
    /// rejoins the live map with the anger it kept while it was away. One that
    /// is already in the live map was angered again before this lookup: vanilla's
    /// `increaseAnger` adds the anger kept under its UUID immediately if the
    /// hit supplied one. Otherwise this lookup adds it, also uncapped.
    fn convert_from_uuids(&mut self, by_uuid: impl Fn([i32; 4]) -> Option<Who>) {
        let away = std::mem::take(&mut self.unloaded);
        for (uuid, anger) in away {
            match by_uuid(uuid) {
                Some(who) if self.anger.contains_key(&who) => {
                    *self.anger.entry(who).or_default() += anger;
                }
                Some(who) => {
                    self.anger.insert(who, anger);
                    self.suspects.push(who);
                }
                None => {
                    self.unloaded.insert(uuid, anger);
                }
            }
        }
    }
    fn sort_and_update_highest(&mut self) {
        // AngerManagement.Sorter: the angry first, then players, then the
        // angriest; a stable sort keeps the order of ties.
        let anger = self.anger.clone();
        let level = |w: &Who| anger.get(w).copied().unwrap_or(0);
        self.suspects.sort_by(|a, b| {
            let (aa, ab) = (level(a), level(b));
            let (angry_a, angry_b) = (
                AngerLevel::by_anger(aa).is_angry(),
                AngerLevel::by_anger(ab).is_angry(),
            );
            if angry_a != angry_b {
                return if angry_a {
                    std::cmp::Ordering::Less
                } else {
                    std::cmp::Ordering::Greater
                };
            }
            let (player_a, player_b) = (*a == Who::Player, *b == Who::Player);
            if player_a != player_b {
                return if player_a {
                    std::cmp::Ordering::Less
                } else {
                    std::cmp::Ordering::Greater
                };
            }
            ab.cmp(&aa)
        });
        self.highest = match self.suspects.len() {
            0 => 0,
            1 => level(&self.suspects[0]),
            _ => self.suspects.iter().map(&level).max().unwrap_or(0),
        };
    }
    /// `increaseAnger`: the entity's new anger (at most 150).
    pub fn increase(&mut self, who: Who, amount: i32) -> i32 {
        let new_suspect = !self.anger.contains_key(&who);
        let mut current = (self.anger.get(&who).copied().unwrap_or(0) + amount).min(MAX_ANGER);
        // `increaseAnger` adds a returning suspect's saved anger after
        // capping the live increment, before the next UUID scan.
        if new_suspect
            && who == Who::Player
            && let Some(uuid) = self.player
        {
            current = current.saturating_add(self.unloaded.remove(&uuid).unwrap_or(0));
        }
        self.anger.insert(who, current);
        if new_suspect {
            self.suspects.push(who);
        }
        self.sort_and_update_highest();
        current
    }
    pub fn clear(&mut self, who: Who) {
        self.anger.remove(&who);
        self.suspects.retain(|s| *s != who);
        self.sort_and_update_highest();
    }
    /// `getActiveAnger`: the target's anger, or the highest when there is none.
    pub fn active_anger(&self, target: Option<Who>) -> i32 {
        match target {
            None => self.highest,
            Some(t) => self.anger.get(&t).copied().unwrap_or(0),
        }
    }
    /// `getActiveEntity`: the first suspect that can still be targeted.
    pub fn active_entity(&self, can_target: impl Fn(Who) -> bool) -> Option<Who> {
        self.suspects.iter().copied().find(|w| can_target(*w))
    }
    pub fn anger_of(&self, who: Who) -> i32 {
        self.anger.get(&who).copied().unwrap_or(0)
    }
    pub fn suspects(&self) -> &[Who] {
        &self.suspects
    }
    /// The anger at player `uuid`, seen this tick or not.
    fn player_anger(&self, uuid: [i32; 4]) -> i32 {
        if self.player == Some(uuid) {
            self.anger_of(Who::Player)
        } else {
            self.unloaded.get(&uuid).copied().unwrap_or(0)
        }
    }
    /// `increaseAnger` for a player the tick does not see: their anger waits under their UUID.
    fn increase_unseen(&mut self, uuid: [i32; 4], amount: i32) -> i32 {
        let anger = self.unloaded.entry(uuid).or_default();
        *anger = anger.saturating_add(amount).min(MAX_ANGER);
        *anger
    }
    /// The tick now sees player `uuid`: the anger kept under their UUID is live.
    fn seen(&mut self, uuid: [i32; 4]) {
        let Some(anger) = self.unloaded.remove(&uuid) else {
            return;
        };
        self.player = Some(uuid);
        if !self.anger.contains_key(&Who::Player) {
            self.suspects.push(Who::Player);
        }
        *self.anger.entry(Who::Player).or_default() += anger;
        self.sort_and_update_highest();
    }
    /// The UUID of the player `Who::Player` stands for in [`Self::suspects`].
    pub fn player(&self) -> Option<[i32; 4]> {
        self.player
    }
}

/// `AngerManagement.Sorter` between two players: whether `anger` puts one before a player
/// with `other` (equal anger keeps the order).
fn comes_first(anger: i32, other: i32) -> bool {
    let angry = |a| AngerLevel::by_anger(a).is_angry();
    (angry(anger), anger) > (angry(other), other)
}

/// The warden's state: anger, its vibration listener and its brain.
#[derive(Clone, Debug, Default)]
pub struct Warden {
    pub anger: AngerManagement,
    pub vibration: sculk::Data,
    pub brain: Brain,
    /// `getClientAngerLevel`, synchronised once a second.
    pub client_anger: i32,
    /// Attackers noted by `hurtServer` and not yet reacted to. Who::Player
    /// alone is ambiguous between the damage call and the next AI tick.
    hurt_by: Vec<(Who, bool, Option<[i32; 4]>)>,
}
impl Warden {
    /// Resolve the player view before the brain consumes queued hits. A
    /// rejected hit does not set the normal last-attacker binding.
    pub fn hurt_players(&self) -> impl Iterator<Item = [i32; 4]> + '_ {
        self.anger
            .hurt_player
            .into_iter()
            .chain(self.hurt_by.iter().filter_map(|hit| hit.2))
    }

    pub fn target(&self) -> Option<Who> {
        self.brain.mem.attack_target.value()
    }

    /// A player leaving the level must not hand their anger or attack
    /// target to `selected`, whoever the warden can see now.
    fn release_absent_player(&mut self, selected: Option<[i32; 4]>) {
        if let Some(uuid) = self.anger.player
            && selected != Some(uuid)
        {
            let anger = self.anger.anger_of(Who::Player);
            if anger > 0 {
                self.anger.unloaded.insert(uuid, anger);
                self.anger.clear(Who::Player);
            }
            if self.target() == Some(Who::Player) {
                self.brain.mem.attack_target.clear();
            }
            if self.brain.mem.roar_target.value() == Some(Who::Player) {
                self.brain.mem.roar_target.clear();
            }
            self.anger.player = None;
            self.anger.hurt_player = None;
        }
    }

    /// Give the live player slot to `selected`, the player this tick sees. The one who had it
    /// keeps their anger under their UUID.
    fn bind_player(&mut self, selected: Option<[i32; 4]>) {
        let bound = self.anger.hurt_player;
        self.release_absent_player(selected);
        if let Some(uuid) = bound
            && selected == Some(uuid)
        {
            // `see_angriest_player` chose the player this tick sees.
            self.anger.seen(uuid);
            self.anger.hurt_player = Some(uuid);
        }
    }
}

pub fn register(m: &mut Mob) {
    // The brain at construction, with the mob's own type id so a mod part's
    // behaviors join it (arismoko/horizon#824).
    let id = m.kind.id.clone();
    let st = Warden {
        brain: Brain::new(&id, 0),
        ..Warden::default()
    };
    m.extra.warden = Some(Box::new(st));
    m.ai.nav.can_float = true;
    // Warden.createNavigation: its PathFinder's `distance` is `distanceToXZ`.
    m.ai.nav.horizontal_step_cost = true;
    m.set_malus(PathType::UnpassableRail, 0.0);
    m.set_malus(PathType::Damaging, 8.0);
    m.set_malus(PathType::PowderSnow, 8.0);
    m.set_malus(PathType::Lava, 8.0);
    m.set_malus(PathType::Fire, 0.0);
    m.set_malus(PathType::FireInNeighbor, 0.0);
    // Brain.Provider.makeBrain: the sensors start on a random phase.
    delay_sensors(m);
}
/// `Sensor.randomlyDelayStart` for the warden's two sensors, from its random.
pub fn delay_sensors(m: &mut Mob) {
    if let Some(mut st) = m.extra.warden.take() {
        st.brain.delay_sensors(&mut m.random);
        m.extra.warden = Some(st);
    }
}
/// A brain whose `RunOne` shuffles with `seed` (vanilla seeds it from the
/// clock; harnesses seed both sides alike), its sensors delayed again.
pub fn init_brain(m: &mut Mob, seed: i64) {
    if let Some(st) = m.extra.warden.as_mut() {
        let mem = std::mem::take(&mut st.brain.mem);
        let id = m.kind.id.clone();
        st.brain = Brain::new(&id, seed);
        st.brain.mem = mem;
    }
    delay_sensors(m);
}
/// `Warden.finalizeSpawn`: a minute until it digs back down; a summoned
/// warden climbs out of the ground first.
pub fn finalize(m: &mut Mob, triggered: bool, events: &mut Vec<MobEvent>) {
    if m.extra.warden.is_none() {
        return;
    }
    warden_brain::mem(m)
        .dig_cooldown
        .set_ttl((), DIGGING_COOLDOWN);
    if triggered {
        set_pose(m, Pose::Emerging);
        warden_brain::mem(m)
            .is_emerging
            .set_ttl((), EMERGE_DURATION);
        sound(m, "entity.warden.agitated", 5.0, 1.0, events);
    }
}
fn at(m: &Mob) -> [f64; 3] {
    [m.position.x, m.position.y, m.position.z]
}
/// `Entity.playSound`: nothing from a silent warden.
fn sound(m: &Mob, name: &'static str, volume: f32, pitch: f32, events: &mut Vec<MobEvent>) {
    if !m.silent {
        events.push(MobEvent::Sound(name, at(m), volume, pitch));
    }
}
fn closer_than(m: &Mob, p: Vec3, horizontal: f64, vertical: f64) -> bool {
    let (dx, dy, dz) = (p.x - m.position.x, p.y - m.position.y, p.z - m.position.z);
    dx * dx + dz * dz < horizontal * horizontal && dy * dy < vertical * vertical
}

/// The mob part of `Warden.canTargetEntity` that a `GameEvent.Context`'s
/// `targetable` flag carries: alive, not a warden, not invulnerable.
pub fn can_be_targeted(m: &Mob) -> bool {
    m.alive() && m.species() != Species::Warden && !m.is_invulnerable()
}

/// `Warden.canTargetEntity`: living, neither creative nor spectator, not a
/// warden, not an ally, not entity-invulnerable (`Entity.isInvulnerable`:
/// the permanent flag or the temporary window, not the player's
/// invulnerable ability) nor vanished, alive, and its box within the world
/// border. (An armor stand never arrives as a `Who`.)
pub fn can_target(w: &MobWorld, warden: u32, who: Who) -> bool {
    let targetable = match who {
        Who::Player => w.selected_player().is_some_and(|p| {
            p.alive && !p.creative && !p.spectator && !p.entity_invulnerable && !p.hidden
        }),
        Who::Mob(id) => w
            .seen(id)
            .is_some_and(|s| s.alive && s.species != Species::Warden && !s.invulnerable),
    };
    let allied = match who {
        Who::Player => {
            let selected_team = w
                .selected_player()
                .and_then(|p| p.team.as_ref().map(|(name, _)| name.as_ref()));
            let warden_team = w.teams.mobs.get(&warden).map(|team| team.name.as_str());
            selected_team.zip(warden_team).is_some_and(|(a, b)| a == b)
                || (selected_team.is_none() && warden_brain::allied(&w.teams, warden, Some(who)))
        }
        Who::Mob(_) => warden_brain::allied(&w.teams, warden, Some(who)),
    };
    targetable
        && !allied
        && w.target_info(who)
            .is_some_and(|t| warden_brain::box_within_border(w.border, t.bounds))
}
fn position_of(w: &MobWorld, who: Who) -> Option<Vec3> {
    w.target_info(who).map(|t| t.position)
}

// ---- anger ----

/// `Warden.increaseAngerAt`.
pub(super) fn increase_anger(
    m: &mut Mob,
    w: &MobWorld,
    who: Option<Who>,
    amount: i32,
    play_sound: bool,
    events: &mut Vec<MobEvent>,
) {
    let Some(who) = who else { return };
    if m.no_ai || !can_target(w, m.id, who) {
        return;
    }
    warden_brain::set_dig_cooldown(m);
    // `AngerManagement` keys a suspect by its entity, so a player keeps their
    // own UUID in the save whatever raised the anger: a hit, a vibration, a
    // projectile or a push.
    if who == Who::Player
        && let Some(st) = m.extra.warden.as_mut()
    {
        let selected = w.selected_player().map(|p| p.uuid);
        st.release_absent_player(selected);
        st.anger.player = selected;
    }
    // `getTarget() instanceof Player` in vanilla: the validated target.
    let maybe_switch = valid_brain_target(m, w) != Some(Who::Player);
    let Some(st) = m.extra.warden.as_mut() else {
        return;
    };
    let new = st.anger.increase(who, amount);
    if who == Who::Player
        && maybe_switch
        && AngerLevel::by_anger(new).is_angry()
        && warden_brain::mem(m).attack_target.present()
        && let TargetChange::Set(target) = w.change_target(m, true, None)
    {
        warden_brain::mem(m).attack_target.set_opt(target);
    }
    if play_sound && pose(m) != Pose::Roaring {
        let level = level_with_unseen(m, w);
        let pitch = m.voice_pitch();
        sound(m, level.listening_sound(), 10.0, pitch, events);
    }
}
/// Run `f` as if the tick saw player `uuid`; `None` when they are not in the level.
fn as_named_player<R>(
    m: &mut Mob,
    w: &MobWorld,
    uuid: [i32; 4],
    f: impl FnOnce(&mut Mob, &MobWorld) -> R,
) -> Option<R> {
    let (key, _) = w.level_players().find(|(_, p)| p.uuid == uuid)?;
    Some(w.as_player(m, key, f))
}
/// `Warden.increaseAngerAt` a player the tick does not see (#28901): `Who::Player` stands for
/// one player, so the anger goes under this one's UUID, and the warden's next tick sees them
/// once they come first ([`see_angriest_player`]).
fn increase_unseen_anger(
    m: &mut Mob,
    w: &MobWorld,
    uuid: [i32; 4],
    amount: i32,
    events: &mut Vec<MobEvent>,
) {
    if m.no_ai || as_named_player(m, w, uuid, |m, w| can_target(w, m.id, Who::Player)) != Some(true)
    {
        return;
    }
    warden_brain::set_dig_cooldown(m);
    let maybe_switch = valid_brain_target(m, w) != Some(Who::Player);
    let Some(st) = m.extra.warden.as_mut() else {
        return;
    };
    let new = st.anger.increase_unseen(uuid, amount);
    if maybe_switch
        && AngerLevel::by_anger(new).is_angry()
        && warden_brain::mem(m).attack_target.present()
        && let TargetChange::Set(target) = w.change_target(m, true, None)
    {
        warden_brain::mem(m).attack_target.set_opt(target);
    }
    see_angriest_player(m, w);
    if pose(m) != Pose::Roaring {
        let level = level_with_unseen(m, w);
        let pitch = m.voice_pitch();
        sound(m, level.listening_sound(), 10.0, pitch, events);
    }
}
/// `Warden.getActiveAnger` with the players in the level whom the tick does not see: without a
/// target it is the highest anger of all suspects.
fn active_anger_with_unseen(m: &Mob, w: &MobWorld) -> i32 {
    let Some(st) = m.extra.warden.as_ref() else {
        return 0;
    };
    let target = valid_brain_target(m, w);
    let seen = st.anger.active_anger(target);
    if target.is_some() {
        return seen;
    }
    w.level_players()
        .map(|(_, p)| st.anger.player_anger(p.uuid))
        .fold(seen, i32::max)
}
/// `Warden.getAngerLevel` over [`active_anger_with_unseen`].
fn level_with_unseen(m: &Mob, w: &MobWorld) -> AngerLevel {
    AngerLevel::by_anger(active_anger_with_unseen(m, w))
}
/// Bind the next tick (`lan_mobs::player_for`) to the player who comes first in
/// `AngerManagement.suspects`. A player it roars at or attacks stays its target, whoever is
/// angriest.
fn see_angriest_player(m: &mut Mob, w: &MobWorld) {
    let keeps_target = valid_brain_target(m, w) == Some(Who::Player)
        || warden_brain::mem(m).roar_target.value() == Some(Who::Player);
    if keeps_target {
        return;
    }
    let Some(st) = m.extra.warden.as_ref() else {
        return;
    };
    // `getTopSuspect` skips a suspect it cannot target, so their anger sets no bar.
    let live = if can_target(w, m.id, Who::Player) {
        st.anger.anger_of(Who::Player)
    } else {
        0
    };
    let mut first = (None, live);
    let unseen: Vec<([i32; 4], i32)> = st.anger.unloaded().collect();
    for (uuid, anger) in unseen {
        if comes_first(anger, first.1)
            && as_named_player(m, w, uuid, |m, w| can_target(w, m.id, Who::Player)) == Some(true)
        {
            first = (Some(uuid), anger);
        }
    }
    if let (Some(uuid), Some(st)) = (first.0, m.extra.warden.as_mut()) {
        st.anger.hurt_player = Some(uuid);
    }
}
/// `Warden.getEntityAngryAt`.
pub(super) fn entity_angry_at(m: &Mob, w: &MobWorld) -> Option<Who> {
    let st = m.extra.warden.as_ref()?;
    if anger_level_in(m, w).is_angry() {
        st.anger.active_entity(|e| can_target(w, m.id, e))
    } else {
        None
    }
}
/// `Warden.getAngerLevel`.
pub fn anger_level(m: &Mob) -> AngerLevel {
    m.extra.warden.as_ref().map_or(AngerLevel::Calm, |s| {
        AngerLevel::by_anger(s.anger.active_anger(s.target()))
    })
}

/// `Warden.getAngerLevel` where the world can answer validity:
/// `getActiveAnger(getTarget())` takes the validated target, so a stored
/// target `canTargetEntity` refuses falls back to the highest anger
/// (`active_anger(None)`) instead of its own. [`anger_level`] stays for
/// readers with no world view (the control-socket description).
pub fn anger_level_in(m: &Mob, w: &MobWorld) -> AngerLevel {
    m.extra.warden.as_ref().map_or(AngerLevel::Calm, |s| {
        AngerLevel::by_anger(s.anger.active_anger(valid_brain_target(m, w)))
    })
}

// ---- damage ----

/// `Warden.isInvulnerableTo`: while digging or emerging.
pub fn accepts_damage(m: &Mob, source: &Damage) -> bool {
    !(digging_or_emerging(m) && !source.kind.bypasses_invulnerability())
}
/// `Warden.hurtServer`'s reaction, handled at the warden's next tick.
pub fn hurt(m: &mut Mob, source: &Damage, attack: &Attack) {
    if m.no_ai || digging_or_emerging(m) {
        return;
    }
    let entities = attack.mob_entities(source);
    if let Some(attacker) = entities.causing
        && let Some(st) = m.extra.warden.as_mut()
    {
        let player = attack.player_uuid.filter(|_| attacker == Who::Player);
        st.hurt_by.push((attacker, entities.is_direct, player));
    }
}
/// The rest of `Warden.hurtServer`.
fn handle_hurt(m: &mut Mob, w: &MobWorld, events: &mut Vec<MobEvent>) {
    let Some(st) = m.extra.warden.as_mut() else {
        return;
    };
    st.bind_player(w.selected_player().map(|p| p.uuid));
    let hurt = std::mem::take(&mut st.hurt_by);
    let amount = AngerLevel::Angry.minimum() + ON_HURT_ANGER_BOOST;
    for (who, direct, player) in hurt {
        if let Some(uuid) = player {
            if w.selected_player().map(|p| p.uuid) != Some(uuid)
                && !turn_on_attacker(m, w, uuid, direct, events)
            {
                // A player who left keeps anger under their UUID. A player
                // still in the level must pass canTargetEntity to gain anger.
                if as_named_player(m, w, uuid, |m, w| can_target(w, m.id, Who::Player))
                    != Some(false)
                {
                    m.extra
                        .warden
                        .as_mut()
                        .unwrap()
                        .anger
                        .increase_unseen(uuid, amount);
                }
                continue;
            }
            m.extra.warden.as_mut().unwrap().anger.hurt_player = Some(uuid);
        }
        increase_anger(m, w, Some(who), amount, false, events);
        if !warden_brain::mem(m).attack_target.present()
            && let Some(p) = position_of(w, who)
            && (direct || m.distance_sqr(p) < 25.0)
        {
            warden_brain::set_attack_target(m, w, who);
        }
    }
}
/// `Warden.hurtServer` attacks whoever hits it while it has no target, also when the tick sees
/// another player (one it was angry at): the tick turns to the attacker. False when it stays.
fn turn_on_attacker(
    m: &mut Mob,
    w: &MobWorld,
    uuid: [i32; 4],
    direct: bool,
    events: &mut Vec<MobEvent>,
) -> bool {
    if warden_brain::mem(m).attack_target.present()
        || as_named_player(m, w, uuid, |m, w| {
            can_target(w, m.id, Who::Player)
                && (direct
                    || w.selected_player()
                        .is_some_and(|p| m.distance_sqr(p.position) < 25.0))
        }) != Some(true)
    {
        return false;
    }
    let Some(selection) = w.player_selection else {
        return false;
    };
    let attacker = selection.by_uuid(uuid).map(|p| p.entity_id);
    if !attacker.is_some_and(|id| selection.select(id)) {
        return false;
    }
    m.ai.seen_cache.retain(|(who, _)| *who != Who::Player);
    events.push(MobEvent::SeePlayer {
        conn: selection.selected().and_then(|p| p.connection),
    });
    if let Some(st) = m.extra.warden.as_mut() {
        st.release_absent_player(Some(uuid));
        st.anger.seen(uuid);
    }
    true
}
/// `Warden.doPush`: touching something angers it (once a second).
pub fn do_push(m: &mut Mob, w: &MobWorld, who: Who, events: &mut Vec<MobEvent>) {
    if m.no_ai || m.extra.warden.is_none() || warden_brain::mem(m).touch_cooldown.present() {
        return;
    }
    warden_brain::mem(m).touch_cooldown.set_ttl((), 20);
    increase_anger(m, w, Some(who), DEFAULT_ANGER, true, events);
    if let Some(t) = w.target_info(who) {
        let block = [
            t.position.x.floor() as i32,
            t.position.y.floor() as i32,
            t.position.z.floor() as i32,
        ];
        warden_brain::set_disturbance(m, w, block);
    }
}
/// `Warden.doHurtTarget`: the attack keyframes (entity event 4), the impact
/// sound, a sonic boom cooldown, then `Mob.doHurtTarget`.
pub(super) fn do_hurt_target(
    m: &mut Mob,
    target: Who,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
) {
    m.anim.states[ROAR].stop();
    m.anim.states[ATTACK].start(m.age as f32);
    events.push(MobEvent::EntityEvent {
        mob: m.id,
        event: 4,
        at: at(m),
    });
    let pitch = m.voice_pitch();
    sound(m, "entity.warden.attack_impact", 10.0, pitch, events);
    warden_brain::mem(m).sonic_boom_cooldown.set_ttl((), 40);
    let mut cx = warden_brain::cx(w, level, events);
    super::ai::do_hurt_target(m, target, &mut cx);
}

/// The brain's attack target (`Warden.getTarget` before `asValidTarget`).
pub fn brain_target(m: &Mob) -> Option<Who> {
    warden_brain::mem_ref(m).and_then(|mem| mem.attack_target.value())
}

/// `Warden.getTarget`: `Mob.getTargetFromBrain` runs the stored
/// `ATTACK_TARGET` memory through `asValidTarget`, which for a warden is
/// [`can_target`] (`Warden.canTargetEntity`: creative/spectator players,
/// wardens, allies, invulnerable and dead entities are refused; an armor
/// stand never arrives as a `Who`). A refused target reads as `None` and
/// the memory slot is left untouched, as in vanilla: only
/// `StopAttackingIfTargetInvalid` erases it. Behaviors that read the
/// memory raw in vanilla (the sonic boom's start, melee, the walk/look
/// setters) keep using [`brain_target`].
pub fn valid_brain_target(m: &Mob, w: &MobWorld) -> Option<Who> {
    brain_target(m).filter(|who| can_target(w, m.id, *who))
}

// ---- vibrations ----

/// `Warden.VibrationUser.canReceiveVibration`: the event's block within the
/// world border, besides the cooldown, digging and targetable tests.
pub fn can_receive_vibration(
    m: &Mob,
    border: Option<&BorderGeometry>,
    pos: [i32; 3],
    ctx: &Context,
) -> bool {
    let Some(st) = m.extra.warden.as_ref() else {
        return false;
    };
    !m.no_ai
        && m.alive()
        && !st.brain.mem.vibration_cooldown.present()
        && !digging_or_emerging(m)
        && warden_brain::block_within_border(border, pos)
        && (!ctx.living || ctx.targetable)
}
/// `VibrationSystem.Listener.handleGameEvent` for the warden: a free
/// listener within 16 blocks of its eyes schedules what it can hear.
/// `occluded` is `VibrationSystem.Listener.isOccluded`. Returns true when a
/// sneaking player's step was avoided (AVOID_VIBRATION) instead.
pub fn listen(
    m: &mut Mob,
    now: i64,
    vibration: sculk::VibrationEvent,
    pos: [f64; 3],
    ctx: &Context,
    border: Option<&BorderGeometry>,
    occluded: impl Fn([f64; 3], [f64; 3]) -> bool,
) -> bool {
    let eye = [m.position.x, m.position.y + m.kind.eye_height, m.position.z];
    let Some(st) = m.extra.warden.as_ref() else {
        return false;
    };
    if st.vibration.current.is_some() {
        return false;
    }
    let block = |p: [f64; 3]| p.map(|v| i64::from(v.floor() as i32));
    let (source, listener) = (block(pos), block(eye));
    let d = [0, 1, 2].map(|i| source[i] - listener[i]);
    if d[0] * d[0] + d[1] * d[1] + d[2] * d[2] > 256 {
        return false;
    }
    // isValidVibration: the warden can trigger avoid vibration.
    let event = vibration.event;
    if vibration.avoided(ctx) {
        return true;
    }
    let at = [
        pos[0].floor() as i32,
        pos[1].floor() as i32,
        pos[2].floor() as i32,
    ];
    if !vibration.valid(ctx) || !can_receive_vibration(m, border, at, ctx) || occluded(pos, eye) {
        return false;
    }
    let d = [pos[0] - eye[0], pos[1] - eye[1], pos[2] - eye[2]];
    let distance = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt() as f32;
    if let Some(st) = m.extra.warden.as_mut() {
        st.vibration.schedule(
            Info {
                event,
                distance,
                pos,
                source: ctx.source,
                owner: ctx.owner,
                source_uuid: ctx.source_uuid,
                owner_uuid: ctx.owner_uuid,
            },
            now,
        );
    }
    false
}
/// `Level.gameEvent` for the mobs' own movement events from `from` on, as
/// the mob AI probe has no sculk layer: every warden's listener hears them.
pub fn hear_mob_events(
    mobs: &mut crate::join_seq::JoinList<Mob>,
    events: &[MobEvent],
    from: usize,
    w: &MobWorld,
) {
    for e in &events[from..] {
        let MobEvent::GameEvent {
            event,
            at,
            source,
            state,
        } = *e
        else {
            continue;
        };
        let who = mobs.iter().find(|m| m.id == source);
        let name = &w.facts.get(state).name;
        let ctx = Context {
            source: Some(Who::Mob(source).into()),
            affected_state: Some(state),
            dampening_state: w.has_tag("minecraft:dampens_vibrations", name),
            dampens: who.is_some_and(|m| m.species() == Species::Warden),
            targetable: who.is_some_and(can_be_targeted),
            living: true,
            ..Context::default()
        };
        let source_in_border =
            who.is_some_and(|s| warden_brain::box_within_border(w.border, s.bounds()));
        for m in mobs.iter_mut().filter(|m| m.extra.warden.is_some()) {
            let ctx = warden_brain::heard_by(ctx, &w.teams, m.id, source_in_border);
            listen(
                m,
                w.game_time,
                sculk::Listener::Warden.bind(event, None),
                at,
                &ctx,
                w.border,
                |a, b| {
                    sculk::is_occluded(a, b, |p| {
                        let block = w.world.block(p.x, p.y, p.z);
                        w.has_tag(
                            "minecraft:occludes_vibration_signals",
                            &w.facts.get(block).name,
                        )
                    })
                },
            );
        }
    }
}
/// `Warden.VibrationUser.onReceiveVibration`.
fn receive_vibration(m: &mut Mob, w: &MobWorld, info: Info, events: &mut Vec<MobEvent>) {
    // The vibration arrives before the AI step: the live slot can still be the last tick's player.
    if let Some(st) = m.extra.warden.as_mut() {
        st.bind_player(w.selected_player().map(|p| p.uuid));
    }
    if !m.alive() {
        return;
    }
    warden_brain::mem(m).vibration_cooldown.set_ttl((), 40);
    // Entity event 61: the tendrils twitch.
    m.anim.v[TENDRIL] = 10.0;
    events.push(MobEvent::EntityEvent {
        mob: m.id,
        event: 61,
        at: at(m),
    });
    let pitch = m.voice_pitch();
    sound(m, "entity.warden.tendril_clicks", 5.0, pitch, events);
    let origin = [
        info.pos[0].floor() as i32,
        info.pos[1].floor() as i32,
        info.pos[2].floor() as i32,
    ];
    let mut suspicious = origin;
    // A player named by UUID (`source_uuid`) who is not the one this tick sees: their anger
    // is their own, never `Who::Player`'s.
    let unseen = |who: Option<Who>, uuid: Option<[i32; 4]>| {
        uuid.filter(|u| {
            who == Some(Who::Player) && w.selected_player().is_some_and(|p| p.uuid != *u)
        })
    };
    let source = info.source.and_then(|s| s.actor());
    let named = if info.owner.is_some() {
        unseen(info.owner, info.owner_uuid)
    } else {
        unseen(source, info.source_uuid)
    };
    if let Some(owner) = info.owner {
        let at = match named {
            Some(uuid) => w.player_by_uuid(uuid).map(|p| p.position),
            None => position_of(w, owner),
        };
        if let Some(p) = at
            && m.distance_sqr(p) < 900.0
        {
            let amount = if warden_brain::mem(m).recent_projectile.present() {
                let targetable = match named {
                    Some(uuid) => {
                        as_named_player(m, w, uuid, |m, w| can_target(w, m.id, owner)) == Some(true)
                    }
                    None => can_target(w, m.id, owner),
                };
                if targetable {
                    suspicious = [p.x, p.y, p.z].map(|v| v.floor() as i32);
                }
                DEFAULT_ANGER
            } else {
                PROJECTILE_ANGER
            };
            match named {
                Some(uuid) => increase_unseen_anger(m, w, uuid, amount, events),
                None => increase_anger(m, w, Some(owner), amount, true, events),
            }
        }
        warden_brain::mem(m).recent_projectile.set_ttl((), 100);
    } else {
        match named {
            Some(uuid) => increase_unseen_anger(m, w, uuid, DEFAULT_ANGER, events),
            None => increase_anger(m, w, source, DEFAULT_ANGER, true, events),
        }
    }
    let unseen_anger = named.map_or(0, |uuid| {
        m.extra
            .warden
            .as_ref()
            .map_or(0, |st| st.anger.player_anger(uuid))
    });
    if !level_with_unseen(m, w).is_angry() {
        let anger = m.extra.warden.as_ref().map(|st| &st.anger);
        let active = anger.and_then(|a| a.active_entity(|e| can_target(w, m.id, e)));
        // `getActiveEntity() == responsibleEntity`: calm players come before calm mobs.
        let responsible = match (named, active) {
            (Some(_), Some(Who::Player)) => {
                comes_first(unseen_anger, other_targetable_player_anger(m, w, named))
            }
            (Some(_), _) => unseen_anger > other_targetable_player_anger(m, w, named),
            (None, _) => active == source,
        };
        if info.owner.is_some() || active.is_none() || responsible {
            warden_brain::set_disturbance(m, w, suspicious);
        }
    }
}

/// The strongest targetable player suspect other than `excluded`, including
/// players currently outside the selected live slot.
fn other_targetable_player_anger(m: &mut Mob, w: &MobWorld, excluded: Option<[i32; 4]>) -> i32 {
    let mut highest = if w
        .selected_player()
        .is_some_and(|p| Some(p.uuid) != excluded)
        && can_target(w, m.id, Who::Player)
    {
        m.extra
            .warden
            .as_ref()
            .map_or(0, |st| st.anger.anger_of(Who::Player))
    } else {
        0
    };
    let unseen: Vec<_> = m
        .extra
        .warden
        .as_ref()
        .map_or_else(Vec::new, |st| st.anger.unloaded().collect());
    for (uuid, anger) in unseen {
        if Some(uuid) != excluded
            && anger > highest
            && as_named_player(m, w, uuid, |m, w| can_target(w, m.id, Who::Player)) == Some(true)
        {
            highest = anger;
        }
    }
    highest
}

// ---- the server tick ----

/// `Warden.tick` before `super.tick()`: the vibration ticker, and
/// persistence keeping the dig cooldown.
pub fn pre_tick(m: &mut Mob, w: &MobWorld, events: &mut Vec<MobEvent>) {
    if m.extra.warden.is_none() {
        return;
    }
    let tick = m
        .extra
        .warden
        .as_mut()
        .map(|st| {
            st.vibration
                .tick(w.game_time, true, false, |d| d.floor() as i32)
        })
        .unwrap_or_default();
    if let Some((info, travel)) = tick.started {
        let eye = [m.position.x, m.position.y + m.kind.eye_height, m.position.z];
        events.push(MobEvent::Vibration {
            from: info.pos,
            to: eye,
            ticks: travel,
            // `Warden.VibrationUser`: `new EntityPositionSource(warden,
            // warden.getEyeHeight())`.
            source: PositionSource::Entity {
                id: m.id as i32,
                y_offset: m.kind.eye_height as f32,
            },
        });
    }
    if let Some(info) = tick.received {
        receive_vibration(m, w, info, events);
    }
    if m.persistent || super::ai::requires_custom_persistence(m) {
        warden_brain::set_dig_cooldown(m);
    }
}
/// The periodic anger update. Other players in this level share the UUID map
/// with absent suspects, but only the absent ones keep decaying unconditionally.
fn tick_anger(m: &mut Mob, w: &MobWorld) {
    for (key, player) in w.level_players() {
        let Some(st) = m.extra.warden.as_ref() else {
            return;
        };
        if st.anger.unloaded.is_empty() {
            break;
        }
        if st.anger.unloaded.contains_key(&player.uuid)
            && !w.as_player(m, key, |m, w| can_target(w, m.id, Who::Player))
            && let Some(st) = m.extra.warden.as_mut()
        {
            st.anger.unloaded.remove(&player.uuid);
        }
    }
    if let Some(st) = m.extra.warden.as_mut() {
        st.anger.tick(
            |who| can_target(w, m.id, who),
            |uuid| {
                if w.selected_player().is_some_and(|p| p.uuid == uuid) {
                    Some(Who::Player)
                } else {
                    w.who_by_uuid(uuid).filter(|who| *who != Who::Player)
                }
            },
        );
        if st.anger.anger_of(Who::Player) > 0 {
            st.anger.player = w.selected_player().map(|p| p.uuid);
            st.anger.hurt_player = st.anger.player;
        } else if st.target() != Some(Who::Player) {
            st.anger.player = None;
            st.anger.hurt_player = None;
        }
    }
    // `syncClientAngerLevel` reads `getActiveAnger`, which asks the validated `getTarget`.
    let anger = active_anger_with_unseen(m, w);
    if let Some(st) = m.extra.warden.as_mut() {
        st.client_anger = anger;
    }
    see_angriest_player(m, w);
}

/// `Warden.customServerAiStep`: the brain, the darkness pulse, anger and
/// the activity.
pub fn server_ai_step(
    m: &mut Mob,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
) {
    if m.extra.warden.is_none() {
        return;
    }
    handle_hurt(m, w, events);
    warden_brain::tick(m, w, level, events);
    if (i64::from(m.age) + i64::from(m.id)) % 120 == 0 {
        events.push(MobEvent::Darkness {
            at: at(m),
            radius: DARKNESS_RADIUS,
            source: Some(m.id),
        });
    }
    if m.age.is_multiple_of(20) {
        tick_anger(m, w);
    }
    let target_change = m.extra.warden.as_ref().and_then(|st| {
        st.brain
            .will_clear_attack_target()
            .then(|| st.brain.mem.attack_target.value())
    });
    let target_change = target_change.map(|original| match w.change_target(m, true, None) {
        TargetChange::Keep => original,
        TargetChange::Set(target) => target,
    });
    if let Some(st) = m.extra.warden.as_mut() {
        st.brain.update_activity();
        if let Some(target) = target_change {
            st.brain.mem.attack_target.set_opt(target);
        }
    }
}
/// `SonicBoom.tick`: face the target; once the sound delay is over, the
/// beam, the sound, the damage and the knockback.
pub(super) fn tick_sonic_boom(m: &mut Mob, w: &MobWorld, events: &mut Vec<MobEvent>) {
    let Some(target) = warden_brain::mem(m).attack_target.value() else {
        return;
    };
    if let Some(t) = w.target_info(target) {
        m.look_at([t.position.x, t.position.y, t.position.z]);
    }
    let mm = warden_brain::mem(m);
    if mm.sonic_boom_sound_delay.present() || mm.sonic_boom_sound_cooldown.present() {
        return;
    }
    mm.sonic_boom_sound_cooldown.set_ttl((), 60 - 34);
    // `SonicBoom.tick` filters the stored target through `canTargetEntity`
    // for the beam (the look above reads the memory raw, as vanilla does).
    if valid_brain_target(m, w) != Some(target) {
        return;
    }
    let Some(t) = w.target_info(target) else {
        return;
    };
    if !closer_than(m, t.position, 15.0, 20.0) {
        return;
    }
    // The chest attachment: 1.6 up and 0.0 forward.
    let source = [m.position.x, m.position.y + 1.6, m.position.z];
    let eye = [t.position.x, t.eye_y, t.position.z];
    let delta = [eye[0] - source[0], eye[1] - source[1], eye[2] - source[2]];
    let length = (delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2]).sqrt();
    let normal = if length < 1.0e-5 {
        [0.0; 3]
    } else {
        [delta[0] / length, delta[1] / length, delta[2] / length]
    };
    let steps = length.floor() as i32 + 7;
    for i in 1..steps {
        let d = f64::from(i);
        events.push(MobEvent::Particles {
            kind: "sonic_boom",
            at: [
                source[0] + normal[0] * d,
                source[1] + normal[1] * d,
                source[2] + normal[2] * d,
            ],
            count: 0,
        });
    }
    sound(m, "entity.warden.sonic_boom", 3.0, 1.0, events);
    let event = MobEvent::SonicBoom {
        target,
        attacker: m.id,
        from: at(m),
        direction: normal,
    };
    events.push(if target == Who::Player {
        w.route_player_event(event)
    } else {
        event
    });
}
/// `Warden.tick` off the window's client: the heart's clock, the tendril and
/// heart animations, digging crumbs, and keyframes that ended. The heartbeat
/// sound is `playLocalSound` in the client branch, which a server never runs
/// or sends, so nothing is played or drawn from the random here: the window's
/// own `client_tick` plays it.
pub fn ai_step(m: &mut Mob, events: &mut Vec<MobEvent>) {
    heartbeat(m);
    animate(m, events);
}
/// The heart's beat on its clock, from the client's anger level: whether
/// this tick has one (its sound is the caller's).
fn heartbeat(m: &mut Mob) -> bool {
    let Some(st) = m.extra.warden.as_ref() else {
        return false;
    };
    let delay = heart_beat_delay(st.client_anger);
    let beat = i64::from(m.age) % i64::from(delay) == 0;
    if beat {
        m.anim.v[HEART] = 10.0;
    }
    beat
}
/// `Warden.tick` on a client that is not the server: the heartbeat, the heart
/// and tendril animations and the keyframes that ended. The heartbeat is
/// `playLocalSound`, so the server never sends it and each client plays its
/// own; `Warden.clientDiggingParticles` is the client's own work too, so the
/// events are handed back to the caller.
pub fn client_tick(m: &mut Mob, events: &mut Vec<MobEvent>) {
    m.anim.vo = m.anim.v;
    if heartbeat(m) && !m.silent {
        let pitch = m.voice_pitch();
        events.push(MobEvent::LocalSound(
            "entity.warden.heartbeat",
            at(m),
            5.0,
            pitch,
        ));
    }
    animate(m, events);
}
fn animate(m: &mut Mob, events: &mut Vec<MobEvent>) {
    // The animation values count down after the sync of the last tick.
    for slot in [TENDRIL, HEART] {
        if m.anim.v[slot] > 0.0 {
            m.anim.v[slot] -= 1.0;
        }
    }
    let digging_clock = |m: &Mob, slot: usize| {
        m.anim.states[slot]
            .millis(m.age as f32)
            .is_some_and(|ms| (ms as f32) < 4500.0)
    };
    match pose(m) {
        Pose::Emerging if digging_clock(m, EMERGE) => {
            events.push(MobEvent::DigParticles { at: at(m) })
        }
        Pose::Digging if digging_clock(m, DIGGING) => {
            events.push(MobEvent::DigParticles { at: at(m) })
        }
        _ => {}
    }
    // Poses that ended stop their keyframes.
    let p = pose(m);
    if p != Pose::Roaring {
        m.anim.states[ROAR].stop();
    }
    if p != Pose::Sniffing {
        m.anim.states[SNIFF].stop();
    }
    if p != Pose::Emerging {
        m.anim.states[EMERGE].stop();
    }
    if p != Pose::Digging {
        m.anim.states[DIGGING].stop();
    }
    if m.anim.states[ATTACK]
        .millis(m.age as f32)
        .is_some_and(|ms| ms > 1000)
    {
        m.anim.states[ATTACK].stop();
    }
    if m.anim.states[SONIC_BOOM]
        .millis(m.age as f32)
        .is_some_and(|ms| ms > 3500)
    {
        m.anim.states[SONIC_BOOM].stop();
    }
}
/// Test aid: the minute of calm ran out.
pub fn expire_dig_cooldown(m: &mut Mob) {
    if m.extra.warden.is_some() {
        let mm = warden_brain::mem(m);
        mm.dig_cooldown.clear();
        mm.attack_target.clear();
        mm.roar_target.clear();
    }
}
/// The warden's state for the control socket.
pub fn describe(m: &Mob) -> Option<serde_json::Value> {
    let st = m.extra.warden.as_ref()?;
    let anger: Vec<String> = st
        .anger
        .suspects()
        .iter()
        .map(|w| format!("{w:?}={}", st.anger.anger_of(*w)))
        .collect();
    let (activities, memories) = warden_brain::describe(m).unwrap_or_default();
    Some(serde_json::json!({
        "pose": format!("{:?}", pose(m)),
        "activities": activities,
        "memories": memories,
        "anger_level": format!("{:?}", anger_level(m)),
        "anger": anger,
        "vibration": st.vibration.current.map(|i| i.event),
    }))
}
/// `Warden.getHeartBeatDelay`.
pub fn heart_beat_delay(client_anger: i32) -> i32 {
    let anger = client_anger as f32 / AngerLevel::Angry.minimum() as f32;
    40 - (anger.clamp(0.0, 1.0) * 30.0).floor() as i32
}
/// `Warden.getAmbientSound`: none while roaring, digging or emerging.
pub fn ambient_sound(m: &Mob, w: &MobWorld) -> Option<&'static str> {
    if pose(m) == Pose::Roaring || digging_or_emerging(m) {
        None
    } else {
        Some(anger_level_in(m, w).ambient_sound())
    }
}
/// `getTendrilAnimation` / `getHeartAnimation` at the partial tick.
pub fn tendril_animation(m: &Mob, partial: f32) -> f32 {
    m.anim.lerp(TENDRIL, partial) / 10.0
}
pub fn heart_animation(m: &Mob, partial: f32) -> f32 {
    m.anim.lerp(HEART, partial) / 10.0
}

// ---- model ----

/// `WardenModel.setupAnim`.
pub fn anim(m: &Mob, s: &State, p: &mut Poses, animations: &HashMap<String, Animation>) {
    p.xrot("head", s.x_rot.to_radians());
    p.yrot("head", s.y_rot.to_radians());
    // animateWalk
    let speed_modifier = (3.0 * s.speed).min(0.5);
    let adjusted = s.pos * 0.8662;
    let (cos, sin) = (adjusted.mcos(), adjusted.msin());
    let speed_min = speed_modifier.min(0.35);
    let head_z = p.get("head")[5] + 0.3 * sin * speed_modifier;
    p.zrot("head", head_z);
    let head_x = p.get("head")[3] + 1.2 * (adjusted + PI / 2.0).mcos() * speed_min;
    p.xrot("head", head_x);
    p.zrot("body", 0.1 * sin * speed_modifier);
    p.xrot("body", cos * speed_min);
    p.xrot("left_leg", cos * speed_modifier);
    p.xrot("right_leg", (adjusted + PI).mcos() * speed_modifier);
    p.xrot("left_arm", -(0.8 * cos * speed_modifier));
    p.zrot("left_arm", 0.0);
    p.xrot("right_arm", -(0.8 * sin * speed_modifier));
    p.zrot("right_arm", 0.0);
    for (arm, x) in [("left_arm", 13.0), ("right_arm", -13.0)] {
        let a = p.get(arm);
        a[4] = 0.0;
        a[2] = 1.0;
        a[0] = x;
        a[1] = -13.0;
    }
    // animateIdlePose
    let scaled = s.age * 0.1;
    let (wobble_cos, wobble_sin) = (scaled.mcos(), scaled.msin());
    let head_z = p.get("head")[5] + 0.06 * wobble_cos;
    p.zrot("head", head_z);
    let head_x = p.get("head")[3] + 0.06 * wobble_sin;
    p.xrot("head", head_x);
    let body_z = p.get("body")[5] + 0.025 * wobble_sin;
    p.zrot("body", body_z);
    let body_x = p.get("body")[3] + 0.025 * wobble_cos;
    p.xrot("body", body_x);
    // animateTendrils
    let tendril = tendril_animation(m, s.partial)
        * ((f64::from(s.age) * 2.25).cos() * std::f64::consts::PI * f64::from(0.1f32)) as f32;
    p.xrot("left_tendril", tendril);
    p.xrot("right_tendril", -tendril);
    for (slot, name) in [
        (ATTACK, "WardenAnimation.WARDEN_ATTACK"),
        (SONIC_BOOM, "WardenAnimation.WARDEN_SONIC_BOOM"),
        (DIGGING, "WardenAnimation.WARDEN_DIG"),
        (EMERGE, "WardenAnimation.WARDEN_EMERGE"),
        (ROAR, "WardenAnimation.WARDEN_ROAR"),
        (SNIFF, "WardenAnimation.WARDEN_SNIFF"),
    ] {
        if let Some(ms) = m.anim.states[slot].millis(s.age)
            && let Some(a) = animations.get(name)
        {
            a.apply(ms, 1.0, p);
        }
    }
}
/// The emissive layers of `WardenRenderer`: the bioluminescent skin, the
/// pulsating spots, the tendrils and the heart, as (model, texture, alpha).
pub fn emissive_layers(m: &Mob, partial: f32) -> [(&'static str, &'static str, f32); 5] {
    let age = m.age as f32 + partial;
    [
        (
            "warden#bioluminescent",
            "entity/warden/warden_bioluminescent_layer",
            1.0,
        ),
        (
            "warden#pulsating_spots",
            "entity/warden/warden_pulsating_spots_1",
            ((age * 0.045).mcos() * 0.25).max(0.0),
        ),
        (
            "warden#pulsating_spots",
            "entity/warden/warden_pulsating_spots_2",
            ((age * 0.045 + PI).mcos() * 0.25).max(0.0),
        ),
        (
            "warden#tendrils",
            "entity/warden/warden",
            tendril_animation(m, partial),
        ),
        (
            "warden#heart",
            "entity/warden/warden_heart",
            heart_animation(m, partial),
        ),
    ]
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod digging_tests;
#[cfg(test)]
mod two_player_tests;

#[cfg(test)]
mod warden_target_tests;

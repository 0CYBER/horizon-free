//! A flag window: a few seconds of one player's real play around an anticheat flag (or a sample of
//! clean play), as the movement replay took it in, so any later build can play them again and say
//! whether it flags them the same way (docs/anticheat.md, `[anticheat.recorder]`).
//!
//! It holds what the replay reads, not packets: the replay and the record as they were at the
//! window's start (a keyframe), then each server tick's replay turn ([`Step`]): the calls that
//! changed the record since the last one ([`Op`]), what the replay read of the server's copy of the
//! player ([`Sync`]), what it made of the ticks live, and what the game's excuse rules read
//! ([`Excuse`]). The blocks around the player's path are those of the window's start, by name, with
//! each later change in its place among the turns. No address, no chat.
//!
//! The file is gzip over little-endian fields ([`codec`]); [`FORMAT`] changes with its layout and a
//! build refuses a file of another one.

pub mod codec;

use super::excuse;
use super::record::{Change, Record, Worn};
use super::turn::{Turn, Turned, turn};
use super::{Over, Played, Replay};
use crate::motion::PlayerMotion;
use crate::sprint::Keys;
use codec::{R, Result, W};
use horizon_core::geometry::{Aabb, Vec3};
use std::io::{Read, Write};

/// The layout of the file. A build writes `FORMAT` and reads `LEGACY_FORMAT..=FORMAT`.
pub const FORMAT: u32 = 12;
const LEGACY_FORMAT: u32 = 7;
/// Added the fight and its participants; the last format without effects in a status.
const FIGHT_FORMAT: u32 = 8;
/// Added effects in a status; the last format with Riptide levels in launches.
const EFFECTS_FORMAT: u32 = 9;
/// Added launch strength; the last format without mod box entries.
const STRENGTH_FORMAT: u32 = 10;

const MAGIC: &[u8; 8] = b"HZACWIN\0";

/// A window file's name ends so.
pub const EXTENSION: &str = "acw";

/// Calls that changed a player's record, as the hub made them, in order. The record logs them
/// while the recorder runs ([`Record::log`]).
#[derive(Clone, Debug)]
pub enum Op {
    Moved(Option<[f64; 3]>, Option<(f32, f32)>, u8),
    Pong(u64, u64),
    Pinged(u64),
    TickEnd(u8, bool),
    Used(i32),
    BlockUsed(i32),
    Judged(i32, Option<(f32, bool)>),
    Launched(f64, bool),
    Released,
    Changed(u64, Change),
    Wore(Worn),
    Start(Worn),
    MadeAnew,
    ChangedNear(u64, [i32; 3]),
    EntityGone(u64),
    Teleported([f64; 3], bool, Option<bool>),
    Clear,
    /// More calls came between two turns than the log keeps: the ones after it are gone.
    Lost,
    /// The backlog credit kept while no replay plays, set outside a turn (a respawn's top-up).
    Lag(super::LagCredit),
}

/// The most calls a record logs between two turns (a client sending a burst of a few seconds of
/// ticks makes a few hundred).
pub const OPS_KEPT: usize = 4096;

impl Op {
    /// The call made again on `record`.
    pub fn apply(&self, record: &mut Record) {
        match self {
            Self::Moved(p, r, f) => record.moved(*p, *r, *f),
            Self::Pong(tick, sent) => {
                record.pong(*tick, *sent);
            }
            Self::Pinged(tick) => record.pinged(*tick),
            Self::TickEnd(input, sprinting) => {
                record.tick_end(*input, *sprinting);
            }
            Self::Used(sequence) => record.used(*sequence),
            Self::BlockUsed(sequence) => record.block_used(*sequence),
            Self::Judged(sequence, slowed) => record.judged(*sequence, *slowed),
            Self::Launched(strength, lift) => record.launched(*strength, *lift),
            Self::Released => record.released(),
            Self::Changed(tick, change) => record.changed(*tick, *change),
            Self::Wore(worn) => record.wore(worn.clone()),
            Self::Start(worn) => record.start(worn.clone()),
            Self::MadeAnew => record.made_anew(),
            Self::ChangedNear(tick, pos) => record.changed_near(*tick, *pos),
            Self::EntityGone(tick) => record.entity_gone(*tick),
            Self::Teleported(at, kept, Some(flying)) => {
                record.teleported_with_flight(*at, *kept, *flying);
            }
            Self::Teleported(at, kept, None) => record.teleported(*at, *kept),
            Self::Clear => record.clear(),
            Self::Lost => {}
            Self::Lag(lag) => record.set_lag(*lag),
        }
    }

    fn put(&self, w: &mut W) {
        match self {
            Self::Moved(p, r, f) => {
                w.u8(0);
                w.opt(*p, W::three);
                w.opt(*r, |w, (yaw, pitch)| {
                    w.f32(yaw);
                    w.f32(pitch);
                });
                w.u8(*f);
            }
            Self::Pong(a, b) => {
                w.u8(1);
                w.u64(*a);
                w.u64(*b);
            }
            Self::Pinged(t) => {
                w.u8(2);
                w.u64(*t);
            }
            Self::TickEnd(i, s) => {
                w.u8(3);
                w.u8(*i);
                w.bool(*s);
            }
            Self::Used(sequence) => {
                w.u8(4);
                w.i32(*sequence);
            }
            Self::Changed(t, c) => {
                w.u8(5);
                w.u64(*t);
                codec::put_change(w, *c);
            }
            Self::Wore(worn) => {
                w.u8(6);
                codec::put_worn(w, worn);
            }
            Self::Start(worn) => {
                w.u8(7);
                codec::put_worn(w, worn);
            }
            Self::MadeAnew => w.u8(8),
            Self::ChangedNear(t, p) => {
                w.u8(9);
                w.u64(*t);
                w.pos(*p);
            }
            Self::EntityGone(t) => {
                w.u8(10);
                w.u64(*t);
            }
            Self::Teleported(at, kept, flying) => {
                w.u8(11);
                w.three(*at);
                w.bool(*kept);
                w.opt(*flying, W::bool);
            }
            Self::Clear => w.u8(12),
            Self::Lost => w.u8(13),
            Self::Launched(strength, lift) => {
                w.u8(14);
                w.f64(*strength);
                w.bool(*lift);
            }
            Self::Released => w.u8(15),
            Self::Judged(sequence, slowed) => {
                w.u8(16);
                w.i32(*sequence);
                w.opt(*slowed, |w, (speed, slows)| {
                    w.f32(speed);
                    w.bool(slows);
                });
            }
            Self::BlockUsed(sequence) => {
                w.u8(18);
                w.i32(*sequence);
            }
            Self::Lag(lag) => {
                w.u8(17);
                w.opt(lag.left, W::u32);
                w.opt(lag.topped_up, W::u64);
            }
        }
    }

    fn get(r: &mut R, template: &codec::Attributes) -> Result<Self> {
        Ok(match r.u8()? {
            0 => Self::Moved(
                r.opt(R::three)?,
                r.opt(|r| Ok((r.f32()?, r.f32()?)))?,
                r.u8()?,
            ),
            1 => Self::Pong(r.u64()?, r.u64()?),
            2 => Self::Pinged(r.u64()?),
            3 => Self::TickEnd(r.u8()?, r.bool()?),
            4 => Self::Used(r.i32()?),
            5 => Self::Changed(r.u64()?, codec::get_change(r)?),
            6 => Self::Wore(codec::get_worn(r, template)?),
            7 => Self::Start(codec::get_worn(r, template)?),
            8 => Self::MadeAnew,
            9 => Self::ChangedNear(r.u64()?, r.pos()?),
            10 => Self::EntityGone(r.u64()?),
            11 => Self::Teleported(r.three()?, r.bool()?, r.opt(R::bool)?),
            12 => Self::Clear,
            13 => Self::Lost,
            14 => {
                let strength = if r.launch_strength() {
                    r.f64()?
                } else {
                    super::launch::stock_strength(r.u8()?)
                };
                Self::Launched(strength, r.bool()?)
            }
            15 => Self::Released,
            16 => Self::Judged(r.i32()?, r.opt(|r| Ok((r.f32()?, r.bool()?)))?),
            17 => Self::Lag(super::LagCredit {
                left: r.opt(R::u32)?,
                topped_up: r.opt(R::u64)?,
            }),
            18 => Self::BlockUsed(r.i32()?),
            o => return Err(format!("no record call {o}")),
        })
    }
}

/// What the replay reads of the server's copy of the player on every tick it plays (`sync`, and
/// the attributes, effects and flight of a change whose own aren't known).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sync {
    pub flags: [bool; 10],
    pub flying_speed: f32,
    pub item_use_speed: Option<f32>,
    pub border: Option<([f64; 2], f64, i32)>,
    pub status: Vec<u8>,
    /// The attributes as [`codec::put_attributes`] wrote them; None in a step: as at the last one.
    pub attributes: Option<Vec<u8>>,
}

impl Sync {
    pub fn of(server: &PlayerMotion) -> Self {
        let (mut sync, mut attributes) = (Self::default(), W::default());
        sync.read(server, &mut attributes);
        sync.attributes = Some(attributes.0);
        sync
    }

    /// [`Sync::of`] into this one, whose buffers it keeps, the attributes into `attributes`
    /// instead (emptied first; None here).
    pub fn read(&mut self, server: &PlayerMotion, attributes: &mut W) {
        let s = server;
        self.flags = [
            s.may_fly,
            s.flying,
            s.invulnerable,
            s.spectator,
            s.sleeping,
            s.glider,
            s.item_use_slows_sprint,
            s.leather_boots,
            s.freeze_immune,
            s.burn_from_stepping_immune,
        ];
        self.flying_speed = s.flying_speed;
        self.item_use_speed = s.item_use_speed;
        self.border = s
            .border
            .as_ref()
            .map(|b| (b.center(), b.size(), b.absolute_max()));
        let mut status = W(std::mem::take(&mut self.status));
        status.0.clear();
        codec::put_status(&mut status, &s.status);
        self.status = status.0;
        attributes.0.clear();
        codec::put_attributes(attributes, &s.attributes);
        self.attributes = None;
    }

    /// Onto `server`, the copy a replay of the window reads.
    pub fn apply(&self, server: &mut PlayerMotion) -> Result<()> {
        self.apply_as(server, false)
    }

    fn apply_as(&self, server: &mut PlayerMotion, legacy: bool) -> Result<()> {
        [
            server.may_fly,
            server.flying,
            server.invulnerable,
            server.spectator,
            server.sleeping,
            server.glider,
            server.item_use_slows_sprint,
            server.leather_boots,
            server.freeze_immune,
            server.burn_from_stepping_immune,
        ] = self.flags;
        server.flying_speed = self.flying_speed;
        server.item_use_speed = self.item_use_speed;
        server.border = match self.border {
            Some((center, size, max)) => Some(
                horizon_core::geometry::border::BorderGeometry::new(center, size, max)
                    .map_err(|e| format!("border: {e:?}"))?,
            ),
            None => None,
        };
        server.status = codec::get_status(&mut R::of(&self.status, legacy))?;
        if let Some(attributes) = &self.attributes {
            let mut fresh = server.attributes.clone();
            codec::get_attributes(&mut R::new(attributes), &mut fresh)?;
            server.attributes = fresh;
        }
        Ok(())
    }

    fn put(&self, w: &mut W) {
        self.flags.iter().for_each(|&f| w.bool(f));
        w.f32(self.flying_speed);
        w.opt(self.item_use_speed, W::f32);
        w.opt(self.border, |w, ([x, z], size, max)| {
            w.f64(x);
            w.f64(z);
            w.f64(size);
            w.i32(max);
        });
        w.bytes(&self.status);
        w.opt(self.attributes.as_deref(), W::bytes);
    }

    fn get(r: &mut R) -> Result<Self> {
        let mut flags = [false; 10];
        for f in &mut flags {
            *f = r.bool()?;
        }
        Ok(Self {
            flags,
            flying_speed: r.f32()?,
            item_use_speed: r.opt(R::f32)?,
            border: r.opt(|r| Ok(([r.f64()?, r.f64()?], r.f64()?, r.i32()?)))?,
            status: r.bytes()?.to_vec(),
            attributes: r.opt(|r| Ok(r.bytes()?.to_vec()))?,
        })
    }
}

/// What the game's excuse rules read for a turn ([`super::excuse`]), and what it made of it. Lists
/// hold what is a few blocks farther than the rules look, the nearest first. Live, the entities'
/// kinds are borrowed from the server's entities (`K` = `&str`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Excuse<K = String> {
    pub at: [f64; 3],
    pub previous: [f64; 3],
    /// The player's own entity.
    pub own: i32,
    /// Still on its loading screen; a firework that excuses it ([`excuse::Firework`]); gliding as
    /// the server counts it (its flag, or a landing the client may not know of yet); its riptide
    /// spin's ticks.
    pub loading: bool,
    pub firework: bool,
    pub fall_flying: bool,
    pub riptide: i32,
    /// The chunks its client has, five by five around its own, a bit each (x, then z).
    pub chunks: u32,
    /// Block changes not sent yet, and moving pistons, near it.
    pub unsent: Vec<[i32; 3]>,
    pub pistons: Vec<[i32; 3]>,
    /// Entities near it (id, kind, position), other than its own, and the other placed players in
    /// its level (position, spectator).
    pub entities: Vec<(i32, K, [f64; 3])>,
    pub players: Vec<([f64; 3], bool)>,
    /// A list held more than the window keeps: its farthest are missing.
    pub cut: bool,
    /// What the rules said of the surroundings live, and whether the turn was excused.
    pub surroundings: bool,
    pub excused: bool,
}

impl<K: AsRef<str>> Excuse<K> {
    fn put(&self, w: &mut W) {
        w.three(self.at);
        w.three(self.previous);
        w.i32(self.own);
        for f in [self.loading, self.firework, self.fall_flying] {
            w.bool(f);
        }
        w.i32(self.riptide);
        w.u32(self.chunks);
        for list in [&self.unsent, &self.pistons] {
            w.len(list.len());
            list.iter().for_each(|&p| w.pos(p));
        }
        w.len(self.entities.len());
        for (id, kind, at) in &self.entities {
            w.i32(*id);
            w.str(kind.as_ref());
            w.three(*at);
        }
        w.len(self.players.len());
        for &(at, spectator) in &self.players {
            w.three(at);
            w.bool(spectator);
        }
        for f in [self.cut, self.surroundings, self.excused] {
            w.bool(f);
        }
    }
}

impl Excuse {
    fn get(r: &mut R) -> Result<Self> {
        let at = r.three()?;
        let previous = r.three()?;
        let own = r.i32()?;
        let (loading, firework, fall_flying) = (r.bool()?, r.bool()?, r.bool()?);
        let riptide = r.i32()?;
        let chunks = r.u32()?;
        let mut lists = [Vec::new(), Vec::new()];
        for list in &mut lists {
            for _ in 0..r.count()? {
                list.push(r.pos()?);
            }
        }
        let [unsent, pistons] = lists;
        let mut entities = Vec::new();
        for _ in 0..r.count()? {
            entities.push((r.i32()?, r.str()?, r.three()?));
        }
        let mut players = Vec::new();
        for _ in 0..r.count()? {
            players.push((r.three()?, r.bool()?));
        }
        Ok(Self {
            at,
            previous,
            own,
            loading,
            firework,
            fall_flying,
            riptide,
            chunks,
            unsent,
            pistons,
            entities,
            players,
            cut: r.bool()?,
            surroundings: r.bool()?,
            excused: r.bool()?,
        })
    }
}

/// How the runner judges a turn's excuse: this build's rules run again on what the window holds,
/// or the verdict they gave live on the surroundings (`ANTICHEAT_WINDOWS_VERDICT=recorded`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Verdict {
    #[default]
    Rerun,
    Recorded,
}

impl Verdict {
    /// The surroundings' verdict for a turn played again. Where the excuse's lists were cut, what
    /// decided live may be what didn't fit, so the verdict given live stands.
    pub fn surroundings<K: AsRef<str>>(self, e: &Excuse<K>) -> bool {
        match self {
            Verdict::Rerun if !e.cut => excuse::surroundings(e),
            _ => e.surroundings,
        }
    }
}

/// One server tick's replay turn of the player.
#[derive(Clone, Debug)]
pub struct Step {
    /// Its place among the turns and the block changes the recorder heard.
    pub seq: u64,
    pub tick: u64,
    /// The record's calls since the last turn.
    pub ops: Vec<Op>,
    pub turn: Turn,
    pub sync: Sync,
    /// Solid boxes the mod types supplied for this player in this turn, after stack filtering.
    pub mod_boxes: Vec<Aabb>,
    /// The server's copy of the player whole ([`codec::put_body`]), where the turn made a replay
    /// anew from it.
    pub server: Option<Vec<u8>>,
    /// What the turn made of the ticks live: the ticks that counted, and the ticks it played.
    pub over: Option<Over>,
    pub turned: Turned,
    pub played: Vec<Played>,
    pub excuse: Option<Excuse>,
}

/// A step's own bytes, as the recorder keeps them while the window is open.
pub fn put_step(w: &mut W, step: &Step) {
    w.u8(1);
    w.u64(step.seq);
    w.u64(step.tick);
    w.len(step.ops.len());
    step.ops.iter().for_each(|op| op.put(w));
    let Turn {
        held,
        waiting,
        position,
        tolerance,
        blatant_speed,
    } = step.turn;
    w.bool(held);
    w.bool(waiting);
    w.three(position);
    w.f64(tolerance);
    w.f64(blatant_speed);
    step.sync.put(w);
    w.opt(step.server.as_deref(), W::bytes);
    w.opt(step.over.as_ref(), codec::put_over);
    w.bool(step.turned.fresh);
    w.u64(step.turned.plays);
    w.len(step.played.len());
    step.played.iter().for_each(|p| codec::put_played(w, p));
    if !step.mod_boxes.is_empty() {
        w.u8(5);
        w.len(step.mod_boxes.len());
        for b in &step.mod_boxes {
            w.three(b.min_position().components());
            w.three(b.max_position().components());
        }
    }
}

/// The excuse of the step before it.
pub fn put_excuse<K: AsRef<str>>(w: &mut W, excuse: &Excuse<K>) {
    w.u8(2);
    excuse.put(w);
}

/// Another player involved in a recorded combat/PvP window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Participant {
    pub uuid: u128,
    pub name: String,
    pub entity_id: i32,
}

/// Why an armor or offhand equipment slot changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum EquipSwapCause {
    SwapOffhand = 0,
    ContainerClick = 1,
    CreativeSlot = 2,
    TotemConsume = 3,
    Other = 4,
}

impl EquipSwapCause {
    fn from_u8(v: u8) -> Result<Self> {
        Ok(match v {
            0 => Self::SwapOffhand,
            1 => Self::ContainerClick,
            2 => Self::CreativeSlot,
            3 => Self::TotemConsume,
            4 => Self::Other,
            _ => return Err(format!("no equip swap cause {v}")),
        })
    }
}

/// A server-timed combat/PvP evidence event stored inline in the window stream (tag `3`).
#[derive(Clone, Debug, PartialEq)]
pub enum CombatEventKind {
    CrystalPlace {
        crystal_id: u32,
        pos: [f64; 3],
        support: [i32; 3],
        placer_uuid: Option<u128>,
        placer_entity: Option<i32>,
    },
    CrystalDetonate {
        crystal_id: u32,
        pos: [f64; 3],
        direct_blast: bool,
        actor_uuid: Option<u128>,
        actor_entity: Option<i32>,
    },
    Attack {
        target_id: i32,
        target_uuid: Option<u128>,
        /// The target's entity type; `rejected` or `rejected:<type>` where the anticheat
        /// dropped the attack.
        target_kind: String,
        target_pos: Option<[f64; 3]>,
        attacker_pos: [f64; 3],
        yaw: f32,
        pitch: f32,
        jab: bool,
    },
    Damage {
        source: String,
        amount: f32,
        attacker_id: Option<i32>,
        attacker_uuid: Option<u128>,
        direct_id: Option<u32>,
        victim_pos: [f64; 3],
    },
    HealthChange {
        old_health: f32,
        new_health: f32,
        old_absorption: f32,
        new_absorption: f32,
    },
    /// Armor (`0=head, 1=chest, 2=legs, 3=feet`) or offhand (`4=offhand`) slot change.
    EquipSwap {
        slot: u8,
        old_item: String,
        old_count: u16,
        new_item: String,
        new_count: u16,
        cause: EquipSwapCause,
    },
    /// Totem of Undying activation (`hand`: `0=mainhand`, `1=offhand`, `2=other`).
    TotemPop {
        pos: [f64; 3],
        hand: u8,
        client_tick: u64,
    },
    PvpDeath {
        pos: [f64; 3],
        killer_uuid: Option<u128>,
        killer_entity: Option<i32>,
        damage_type: String,
    },
}

/// One server-timed combat event in a window.
#[derive(Clone, Debug, PartialEq)]
pub struct CombatEvent {
    pub seq: u64,
    pub tick: u64,
    pub kind: CombatEventKind,
}

/// Nearby combatant snapshot entry (players within 24 blocks).
/// `state_bits`: bit 0 sneaking, bit 1 sprinting, bit 2 gliding, bit 3 using item, bit 4 on_ground, bit 5 dead.
#[derive(Clone, Debug, PartialEq)]
pub struct CombatantState {
    pub entity_id: i32,
    pub uuid: u128,
    pub pos: [f64; 3],
    pub vel: [f32; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub health: f32,
    pub absorption: f32,
    pub state_bits: u8,
}

/// Active end crystal within 24 blocks of a player in a combat snapshot.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CrystalState {
    pub entity_id: u32,
    pub pos: [f64; 3],
}

/// Compact snapshot of nearby combatants and crystals at one server tick (tag `4`).
#[derive(Clone, Debug, PartialEq)]
pub struct CombatantsSnapshot {
    pub seq: u64,
    pub tick: u64,
    pub players: Vec<CombatantState>,
    pub crystals: Vec<CrystalState>,
}

/// All decoded streams in a window, in recorded order.
#[derive(Clone, Debug, Default)]
pub struct Timeline {
    pub steps: Vec<Step>,
    pub combat_events: Vec<CombatEvent>,
    pub combatants: Vec<CombatantsSnapshot>,
}

fn put_u128(w: &mut W, v: u128) {
    w.u64((v >> 64) as u64);
    w.u64(v as u64);
}

fn get_u128(r: &mut R) -> Result<u128> {
    Ok((u128::from(r.u64()?) << 64) | u128::from(r.u64()?))
}

/// Append a combat evidence event (tag `3`) into the step stream.
pub fn put_combat_event(w: &mut W, ev: &CombatEvent) {
    w.u8(3);
    w.u64(ev.seq);
    w.u64(ev.tick);
    match &ev.kind {
        CombatEventKind::CrystalPlace {
            crystal_id,
            pos,
            support,
            placer_uuid,
            placer_entity,
        } => {
            w.u8(0);
            w.u32(*crystal_id);
            w.three(*pos);
            w.pos(*support);
            w.opt(*placer_uuid, put_u128);
            w.opt(*placer_entity, W::i32);
        }
        CombatEventKind::CrystalDetonate {
            crystal_id,
            pos,
            direct_blast,
            actor_uuid,
            actor_entity,
        } => {
            w.u8(1);
            w.u32(*crystal_id);
            w.three(*pos);
            w.bool(*direct_blast);
            w.opt(*actor_uuid, put_u128);
            w.opt(*actor_entity, W::i32);
        }
        CombatEventKind::Attack {
            target_id,
            target_uuid,
            target_kind,
            target_pos,
            attacker_pos,
            yaw,
            pitch,
            jab,
        } => {
            w.u8(2);
            w.i32(*target_id);
            w.opt(*target_uuid, put_u128);
            w.str(target_kind);
            w.opt(*target_pos, W::three);
            w.three(*attacker_pos);
            w.f32(*yaw);
            w.f32(*pitch);
            w.bool(*jab);
        }
        CombatEventKind::Damage {
            source,
            amount,
            attacker_id,
            attacker_uuid,
            direct_id,
            victim_pos,
        } => {
            w.u8(3);
            w.str(source);
            w.f32(*amount);
            w.opt(*attacker_id, W::i32);
            w.opt(*attacker_uuid, put_u128);
            w.opt(*direct_id, W::u32);
            w.three(*victim_pos);
        }
        CombatEventKind::HealthChange {
            old_health,
            new_health,
            old_absorption,
            new_absorption,
        } => {
            w.u8(4);
            w.f32(*old_health);
            w.f32(*new_health);
            w.f32(*old_absorption);
            w.f32(*new_absorption);
        }
        CombatEventKind::EquipSwap {
            slot,
            old_item,
            old_count,
            new_item,
            new_count,
            cause,
        } => {
            w.u8(5);
            w.u8(*slot);
            w.str(old_item);
            w.u32(u32::from(*old_count));
            w.str(new_item);
            w.u32(u32::from(*new_count));
            w.u8(*cause as u8);
        }
        CombatEventKind::TotemPop {
            pos,
            hand,
            client_tick,
        } => {
            w.u8(6);
            w.three(*pos);
            w.u8(*hand);
            w.u64(*client_tick);
        }
        CombatEventKind::PvpDeath {
            pos,
            killer_uuid,
            killer_entity,
            damage_type,
        } => {
            w.u8(7);
            w.three(*pos);
            w.opt(*killer_uuid, put_u128);
            w.opt(*killer_entity, W::i32);
            w.str(damage_type);
        }
    }
}

fn get_combat_event(r: &mut R) -> Result<CombatEvent> {
    let seq = r.u64()?;
    let tick = r.u64()?;
    let kind = match r.u8()? {
        0 => CombatEventKind::CrystalPlace {
            crystal_id: r.u32()?,
            pos: r.three()?,
            support: r.pos()?,
            placer_uuid: r.opt(get_u128)?,
            placer_entity: r.opt(R::i32)?,
        },
        1 => CombatEventKind::CrystalDetonate {
            crystal_id: r.u32()?,
            pos: r.three()?,
            direct_blast: r.bool()?,
            actor_uuid: r.opt(get_u128)?,
            actor_entity: r.opt(R::i32)?,
        },
        2 => CombatEventKind::Attack {
            target_id: r.i32()?,
            target_uuid: r.opt(get_u128)?,
            target_kind: r.str()?,
            target_pos: r.opt(R::three)?,
            attacker_pos: r.three()?,
            yaw: r.f32()?,
            pitch: r.f32()?,
            jab: r.bool()?,
        },
        3 => CombatEventKind::Damage {
            source: r.str()?,
            amount: r.f32()?,
            attacker_id: r.opt(R::i32)?,
            attacker_uuid: r.opt(get_u128)?,
            direct_id: r.opt(R::u32)?,
            victim_pos: r.three()?,
        },
        4 => CombatEventKind::HealthChange {
            old_health: r.f32()?,
            new_health: r.f32()?,
            old_absorption: r.f32()?,
            new_absorption: r.f32()?,
        },
        5 => CombatEventKind::EquipSwap {
            slot: r.u8()?,
            old_item: r.str()?,
            old_count: u16::try_from(r.u32()?).map_err(|_| "equip old_count overflow")?,
            new_item: r.str()?,
            new_count: u16::try_from(r.u32()?).map_err(|_| "equip new_count overflow")?,
            cause: EquipSwapCause::from_u8(r.u8()?)?,
        },
        6 => CombatEventKind::TotemPop {
            pos: r.three()?,
            hand: r.u8()?,
            client_tick: r.u64()?,
        },
        7 => CombatEventKind::PvpDeath {
            pos: r.three()?,
            killer_uuid: r.opt(get_u128)?,
            killer_entity: r.opt(R::i32)?,
            damage_type: r.str()?,
        },
        k => return Err(format!("no combat event {k}")),
    };
    Ok(CombatEvent { seq, tick, kind })
}

/// Append a nearby combatants + crystals snapshot (tag `4`) into the step stream.
pub fn put_combatants(w: &mut W, snap: &CombatantsSnapshot) {
    w.u8(4);
    w.u64(snap.seq);
    w.u64(snap.tick);
    w.len(snap.players.len());
    for p in &snap.players {
        w.i32(p.entity_id);
        put_u128(w, p.uuid);
        w.three(p.pos);
        w.f32(p.vel[0]);
        w.f32(p.vel[1]);
        w.f32(p.vel[2]);
        w.f32(p.yaw);
        w.f32(p.pitch);
        w.f32(p.health);
        w.f32(p.absorption);
        w.u8(p.state_bits);
    }
    w.len(snap.crystals.len());
    for c in &snap.crystals {
        w.u32(c.entity_id);
        w.three(c.pos);
    }
}

fn get_combatants(r: &mut R) -> Result<CombatantsSnapshot> {
    let seq = r.u64()?;
    let tick = r.u64()?;
    let mut players = Vec::new();
    for _ in 0..r.count()? {
        players.push(CombatantState {
            entity_id: r.i32()?,
            uuid: get_u128(r)?,
            pos: r.three()?,
            vel: [r.f32()?, r.f32()?, r.f32()?],
            yaw: r.f32()?,
            pitch: r.f32()?,
            health: r.f32()?,
            absorption: r.f32()?,
            state_bits: r.u8()?,
        });
    }
    let mut crystals = Vec::new();
    for _ in 0..r.count()? {
        crystals.push(CrystalState {
            entity_id: r.u32()?,
            pos: r.three()?,
        });
    }
    Ok(CombatantsSnapshot {
        seq,
        tick,
        players,
        crystals,
    })
}

fn get_timeline(r: &mut R, template: &codec::Attributes) -> Result<Timeline> {
    let mut timeline = Timeline::default();
    while !r.done() {
        match r.u8()? {
            1 => {
                let seq = r.u64()?;
                let tick = r.u64()?;
                let mut ops = Vec::new();
                for _ in 0..r.count()? {
                    ops.push(Op::get(r, template)?);
                }
                let turn = Turn {
                    held: r.bool()?,
                    waiting: r.bool()?,
                    position: r.three()?,
                    tolerance: r.f64()?,
                    blatant_speed: r.f64()?,
                };
                let sync = Sync::get(r)?;
                let server = r.opt(|r| Ok(r.bytes()?.to_vec()))?;
                let over = r.opt(codec::get_over)?;
                let turned = Turned {
                    fresh: r.bool()?,
                    plays: r.u64()?,
                };
                let mut played = Vec::new();
                for _ in 0..r.count()? {
                    played.push(codec::get_played(r)?);
                }
                timeline.steps.push(Step {
                    seq,
                    tick,
                    ops,
                    turn,
                    sync,
                    mod_boxes: Vec::new(),
                    server,
                    over,
                    turned,
                    played,
                    excuse: None,
                });
            }
            2 => {
                let excuse = Excuse::get(r)?;
                if let Some(step) = timeline.steps.last_mut() {
                    step.excuse = Some(excuse);
                }
            }
            3 => timeline.combat_events.push(get_combat_event(r)?),
            4 => timeline.combatants.push(get_combatants(r)?),
            5 => {
                let step = timeline
                    .steps
                    .last_mut()
                    .ok_or("mod boxes without a step")?;
                for _ in 0..r.count()? {
                    let lo = r.three()?;
                    let hi = r.three()?;
                    if !(0..3).all(|i| lo[i].is_finite() && hi[i].is_finite() && lo[i] < hi[i]) {
                        return Err("invalid mod box".into());
                    }
                    step.mod_boxes.push(Aabb::new(
                        Vec3::new(lo[0], lo[1], lo[2]),
                        Vec3::new(hi[0], hi[1], hi[2]),
                    ));
                }
            }
            k => return Err(format!("no step entry {k}")),
        }
    }
    Ok(timeline)
}

fn get_steps(r: &mut R, template: &codec::Attributes) -> Result<Vec<Step>> {
    Ok(get_timeline(r, template)?.steps)
}

/// The replay, the record and the server's copy of the player at a turn, before the turn.
#[derive(Clone, Debug, Default)]
pub struct Keyframe {
    pub seq: u64,
    pub tick: u64,
    pub replay: Option<Vec<u8>>,
    pub record: Vec<u8>,
    pub server: Vec<u8>,
}

impl Keyframe {
    pub fn of(
        seq: u64,
        tick: u64,
        replay: Option<&Replay>,
        record: &Record,
        server: &PlayerMotion,
    ) -> Self {
        let replay = replay.map(|replay| {
            let mut w = W::default();
            codec::put_replay(&mut w, replay);
            w.0
        });
        let mut w = W::default();
        codec::put_record(&mut w, record);
        let record = w.0;
        let mut w = W::default();
        codec::put_body(&mut w, server);
        Self {
            seq,
            tick,
            replay,
            record,
            server: w.0,
        }
    }

    pub fn len(&self) -> usize {
        self.replay.as_ref().map_or(0, Vec::len) + self.record.len() + self.server.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// A flag the anticheat raised on the player while the window was open.
#[derive(Clone, Debug, PartialEq)]
pub struct Flag {
    pub tick: u64,
    pub check: String,
    pub weight: f32,
    pub vl: f32,
    pub setback: bool,
    pub kick: bool,
}

/// A block, by name and properties (in name order).
pub type BlockName = (String, Vec<(String, String)>);

/// The blocks around the player's path at the window's start, and the changes to them after it.
#[derive(Clone, Debug, Default)]
pub struct Blocks {
    /// Every change to them was heard: false where the log lost some, or a chunk had gone.
    pub complete: bool,
    pub palette: Vec<BlockName>,
    pub start: Vec<([i32; 3], u32)>,
    /// Later changes: their place among the turns ([`Step::seq`]), where, and the new block.
    pub changes: Vec<(u64, [i32; 3], u32)>,
}

/// One window file.
#[derive(Clone, Debug, Default)]
pub struct Window {
    /// The build that wrote it (`HORIZON_COMMIT`), empty when unknown.
    pub commit: String,
    pub dimension: String,
    /// The server's `[anticheat]` section, as TOML.
    pub config: String,
    pub uuid: u128,
    pub name: String,
    /// What opened it: a check's name, `pvp_death`, or `sample`.
    pub trigger: String,
    pub trigger_tick: u64,
    /// Correlates co-triggered participant windows from the same PvP incident/death (ACW v8).
    pub fight_id: Option<u64>,
    /// Involved players (UUID, name, entity ID) present during this window (ACW v8).
    pub participants: Vec<Participant>,
    pub flags: Vec<Flag>,
    pub keyframe: Keyframe,
    pub blocks: Blocks,
    /// The steps' bytes ([`put_step`], [`put_excuse`], [`put_combat_event`], [`put_combatants`]),
    /// read with [`Window::steps`] or [`Window::timeline`].
    pub steps: Vec<u8>,
    /// Read from a format 7 or 8 file: its statuses carry no effects, and it is written as 8.
    pub legacy_status: bool,
    /// Read from a format 7..9 file: its launches carry stock Riptide levels, not strengths.
    pub legacy_launch: bool,
}

impl Window {
    /// The file's bytes: gzip over the fields.
    pub fn to_bytes(&self) -> std::io::Result<Vec<u8>> {
        let mut w = W::default();
        w.0.extend_from_slice(MAGIC);
        w.u32(if self.legacy_status {
            FIGHT_FORMAT
        } else if self.legacy_launch {
            EFFECTS_FORMAT
        } else {
            FORMAT
        });
        w.str(&self.commit);
        w.str(&self.dimension);
        w.str(&self.config);
        w.u64((self.uuid >> 64) as u64);
        w.u64(self.uuid as u64);
        w.str(&self.name);
        w.str(&self.trigger);
        w.u64(self.trigger_tick);
        w.opt(self.fight_id, W::u64);
        w.len(self.participants.len());
        for p in &self.participants {
            put_u128(&mut w, p.uuid);
            w.str(&p.name);
            w.i32(p.entity_id);
        }
        w.len(self.flags.len());
        for f in &self.flags {
            w.u64(f.tick);
            w.str(&f.check);
            w.f32(f.weight);
            w.f32(f.vl);
            w.bool(f.setback);
            w.bool(f.kick);
        }
        let k = &self.keyframe;
        w.u64(k.seq);
        w.u64(k.tick);
        w.opt(k.replay.as_deref(), W::bytes);
        w.bytes(&k.record);
        w.bytes(&k.server);
        let b = &self.blocks;
        w.bool(b.complete);
        w.len(b.palette.len());
        for (name, properties) in &b.palette {
            w.str(name);
            w.len(properties.len());
            for (k, v) in properties {
                w.str(k);
                w.str(v);
            }
        }
        w.len(b.start.len());
        for &(p, s) in &b.start {
            w.pos(p);
            w.u32(s);
        }
        w.len(b.changes.len());
        for &(seq, p, s) in &b.changes {
            w.u64(seq);
            w.pos(p);
            w.u32(s);
        }
        w.bytes(&self.steps);
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(&w.0)?;
        gz.finish()
    }

    /// Reads formats v7 and v8 (legacy), v9 (launch levels), v10 (launch strengths),
    /// v11 (per-turn mod collision boxes) and v12 (the item use the client was told of).
    pub fn from_bytes(file: &[u8]) -> Result<Self> {
        let mut bytes = Vec::new();
        flate2::read::GzDecoder::new(file)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("not a gzip file: {e}"))?;
        let r = &mut R::new(&bytes);
        let magic: Vec<u8> = (0..MAGIC.len()).map(|_| r.u8()).collect::<Result<_>>()?;
        if magic != MAGIC {
            return Err("not an anticheat window".into());
        }
        let format = r.u32()?;
        if !(LEGACY_FORMAT..=FORMAT).contains(&format) {
            return Err(format!(
                "window format {format}; this build reads format {LEGACY_FORMAT}..={FORMAT}"
            ));
        }
        let commit = r.str()?;
        let dimension = r.str()?;
        let config = r.str()?;
        let uuid = (u128::from(r.u64()?) << 64) | u128::from(r.u64()?);
        let name = r.str()?;
        let trigger = r.str()?;
        let trigger_tick = r.u64()?;
        let (fight_id, participants) = if format >= FIGHT_FORMAT {
            let fight_id = r.opt(R::u64)?;
            let mut participants = Vec::new();
            for _ in 0..r.count()? {
                participants.push(Participant {
                    uuid: get_u128(r)?,
                    name: r.str()?,
                    entity_id: r.i32()?,
                });
            }
            (fight_id, participants)
        } else {
            (None, Vec::new())
        };
        let mut flags = Vec::new();
        for _ in 0..r.count()? {
            flags.push(Flag {
                tick: r.u64()?,
                check: r.str()?,
                weight: r.f32()?,
                vl: r.f32()?,
                setback: r.bool()?,
                kick: r.bool()?,
            });
        }
        let keyframe = Keyframe {
            seq: r.u64()?,
            tick: r.u64()?,
            replay: r.opt(|r| Ok(r.bytes()?.to_vec()))?,
            record: r.bytes()?.to_vec(),
            server: r.bytes()?.to_vec(),
        };
        let complete = r.bool()?;
        let mut palette = Vec::new();
        for _ in 0..r.count()? {
            let name = r.str()?;
            let mut properties = Vec::new();
            for _ in 0..r.count()? {
                properties.push((r.str()?, r.str()?));
            }
            palette.push((name, properties));
        }
        let mut start = Vec::new();
        for _ in 0..r.count()? {
            start.push((r.pos()?, r.u32()?));
        }
        let mut changes = Vec::new();
        for _ in 0..r.count()? {
            changes.push((r.u64()?, r.pos()?, r.u32()?));
        }
        let steps = r.bytes()?.to_vec();
        if !r.done() {
            return Err("bytes after the window's end".into());
        }
        Ok(Self {
            commit,
            dimension,
            config,
            uuid,
            name,
            trigger,
            trigger_tick,
            fight_id,
            participants,
            flags,
            keyframe,
            blocks: Blocks {
                complete,
                palette,
                start,
                changes,
            },
            steps,
            legacy_status: format < EFFECTS_FORMAT,
            legacy_launch: format < STRENGTH_FORMAT,
        })
    }

    /// The steps, their attributes read onto `template` (a new body's).
    pub fn steps(&self, template: &codec::Attributes) -> Result<Vec<Step>> {
        get_steps(
            &mut R::of(&self.steps, self.legacy_status).with_legacy_launch(self.legacy_launch),
            template,
        )
    }

    /// The full timeline (movement steps, combat events, and nearby combatant snapshots).
    pub fn timeline(&self, template: &codec::Attributes) -> Result<Timeline> {
        get_timeline(
            &mut R::of(&self.steps, self.legacy_status).with_legacy_launch(self.legacy_launch),
            template,
        )
    }
}

/// Where a window is played again: a new body, the blocks, and the movement code.
pub trait Scene {
    /// A new body at `at`, for what a body read back doesn't hold.
    fn body(&self, at: Vec3) -> PlayerMotion;
    /// The state with this name and these properties in this build.
    fn state(&self, block: &BlockName) -> Option<u32>;
    fn set(&mut self, at: [i32; 3], state: u32);
    /// One client tick of `body` with these keys and sprinting, as `Game::guest_replay` plays it:
    /// use the turn's mod boxes for both `motion::closest_space` and `MotionWorld::replayed_tick`.
    fn run(
        &mut self,
        body: &mut PlayerMotion,
        keys: Keys,
        sprinting: bool,
        mod_boxes: &[Aabb],
    ) -> crate::Result<()>;
}

/// One turn played again: what it made live and what it makes now.
#[derive(Clone, Debug)]
pub struct Again {
    pub tick: u64,
    pub live: Option<Over>,
    pub now: Option<Over>,
    pub live_turned: Turned,
    pub now_turned: Turned,
    pub live_played: Vec<Played>,
    pub now_played: Vec<Played>,
    /// Whether it counted against no one (excused, or a glide's), live and now (from what the
    /// game read live).
    pub live_excused: bool,
    pub now_excused: bool,
    /// Its excuse's lists were cut: the surroundings' verdict now is the one given live.
    pub cut: bool,
}

impl Again {
    /// It counted against the player: ticks that landed off and weren't excused.
    pub fn flagged(over: Option<&Over>, excused: bool) -> bool {
        over.is_some() && !excused
    }

    /// Whether it played the same, bit for bit.
    pub fn same(&self) -> bool {
        let bits = |o: Option<&Over>| {
            o.map(|o| {
                let mut w = W::default();
                codec::put_over(&mut w, o);
                w.0
            })
        };
        let played = |p: &[Played]| {
            let mut w = W::default();
            p.iter().for_each(|p| codec::put_played(&mut w, p));
            w.0
        };
        bits(self.live.as_ref()) == bits(self.now.as_ref())
            && self.live_turned == self.now_turned
            && played(&self.live_played) == played(&self.now_played)
            && self.live_excused == self.now_excused
    }
}

/// The window's turns played again in `scene`, through this build's replay, each with what it
/// made live, its excuse judged as `verdict` says. Some changes of a step's record calls are a lie
/// to measure the replay against:
/// `lie` may change a step's [`Op::Moved`] positions before they are applied.
pub fn play(
    window: &Window,
    scene: &mut dyn Scene,
    verdict: Verdict,
    mut lie: impl FnMut(usize, &mut Op),
) -> Result<Vec<Again>> {
    let k = &window.keyframe;
    let template = scene.body(Vec3::ZERO);
    let steps = window.steps(&template.attributes)?;
    let mut record = codec::get_record(
        &mut R::of(&k.record, window.legacy_status).with_legacy_launch(window.legacy_launch),
        &template.attributes,
    )?;
    let mut server = scene.body(Vec3::ZERO);
    codec::get_body(&mut R::of(&k.server, window.legacy_status), &mut server)?;
    let mut replay = match &k.replay {
        Some(bytes) => Some(Box::new(codec::get_replay(
            &mut R::of(bytes, window.legacy_status).with_legacy_launch(window.legacy_launch),
            scene.body(Vec3::ZERO),
        )?)),
        None => None,
    };
    // The file doesn't carry it: take what the last tick played had seen.
    if let Some(replay) = &mut replay {
        replay.paid = replay
            .played
            .checked_sub(1)
            .and_then(|last| record.since(last)?.next()?.seen);
    }
    let b = &window.blocks;
    let states: Vec<u32> = b
        .palette
        .iter()
        .map(|block| {
            scene
                .state(block)
                .ok_or_else(|| format!("no block {} {:?} in this build", block.0, block.1))
        })
        .collect::<Result<_>>()?;
    let state = |i: u32| {
        states
            .get(i as usize)
            .copied()
            .ok_or_else(|| format!("no palette entry {i}"))
    };
    for &(at, s) in &b.start {
        scene.set(at, state(s)?);
    }
    let mut changes = b.changes.iter().peekable();
    let mut again = Vec::new();
    for (i, step) in steps.iter().enumerate() {
        while let Some(&&(seq, at, s)) = changes.peek()
            && seq < step.seq
        {
            scene.set(at, state(s)?);
            changes.next();
        }
        // The keyframe was taken after its own turn's calls.
        if i > 0 {
            for op in &step.ops {
                let mut op = op.clone();
                lie(i, &mut op);
                op.apply(&mut record);
            }
        }
        match &step.server {
            Some(bytes) => {
                let mut whole = scene.body(Vec3::ZERO);
                codec::get_body(&mut R::of(bytes, window.legacy_status), &mut whole)?;
                server = whole;
            }
            None => step.sync.apply_as(&mut server, window.legacy_status)?,
        }
        let (now, now_turned) = turn(
            &mut record,
            &mut replay,
            &server,
            step.turn,
            |body: &mut PlayerMotion, keys, sprinting| {
                scene.run(body, keys, sprinting, &step.mod_boxes)
            },
        );
        let n = usize::try_from(now_turned.plays).unwrap_or(usize::MAX);
        let now_played = replay.as_deref().map_or(Vec::new(), |r| {
            r.ticks.iter().rev().take(n).rev().copied().collect()
        });
        // A glide's turn counts against no one, as an excused one ([`excuse::Judged`]).
        let live_excused = step
            .excuse
            .as_ref()
            .zip(step.over.as_ref())
            .is_some_and(|(e, over)| e.excused || excuse::glide(over, e.fall_flying));
        let now_excused = match (&now, &step.excuse) {
            (Some(over), Some(e)) => {
                let around = || verdict.surroundings(e);
                excuse::glide(over, e.fall_flying)
                    || excuse::excuses(over, e.loading, e.firework, false, around)
            }
            _ => false,
        };
        // As the game does.
        if now_excused && let Some(replay) = replay.as_deref_mut() {
            replay.excuse();
        }
        again.push(Again {
            tick: step.tick,
            live: step.over,
            now,
            live_turned: step.turned,
            now_turned,
            live_played: step.played.clone(),
            now_played,
            live_excused,
            now_excused,
            cut: step.excuse.as_ref().is_some_and(|e| e.cut),
        });
    }
    Ok(again)
}

/// A [`Scene`] of the test data's blocks and movement code, with no block but the window's.
#[cfg(test)]
pub(crate) mod test_scene {
    use super::{Aabb, BlockName, Scene};
    use crate::motion::{MotionWorld, PlayerMotion};
    use crate::sprint::Keys;
    use crate::test_fixtures::Vanilla;
    use crate::{chunk::Chunk, world::World};
    use horizon_core::geometry::Vec3;
    use horizon_world::registry::BlockStateId;

    pub struct FixtureScene {
        pub f: &'static Vanilla,
        pub world: World,
    }

    impl FixtureScene {
        pub fn new(f: &'static Vanilla) -> Self {
            let air = f
                .assets
                .registry
                .default_state("minecraft:air")
                .expect("air");
            Self {
                f,
                world: World::new(air, 0),
            }
        }
    }

    impl Scene for FixtureScene {
        fn body(&self, at: Vec3) -> PlayerMotion {
            PlayerMotion::new(&self.f.motion, at).expect("a new body")
        }

        fn state(&self, (name, properties): &BlockName) -> Option<u32> {
            let p: Vec<(&str, &str)> = properties
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            let registry = &self.f.assets.registry;
            registry
                .id_by_properties(name, &p)
                .or_else(|| p.is_empty().then(|| registry.default_state(name)).flatten())
                .map(|s| s.0)
        }

        fn set(&mut self, [x, y, z]: [i32; 3], state: u32) {
            if !self.world.loaded(x, z) {
                let mut chunk = Chunk::empty(x >> 4, z >> 4);
                chunk.lit = true;
                self.world
                    .chunks
                    .insert((x >> 4, z >> 4), std::sync::Arc::new(chunk));
            }
            let _ = self.world.set(x, y, z, BlockStateId(state as _));
        }

        fn run(
            &mut self,
            body: &mut PlayerMotion,
            keys: Keys,
            sprinting: bool,
            mod_boxes: &[Aabb],
        ) -> crate::Result<()> {
            let f = self.f;
            body.nudge = crate::motion::closest_space::closest_space_nudge(
                body,
                &self.world,
                &f.suffocation,
                mod_boxes,
            );
            MotionWorld {
                entities: mod_boxes,
                player: body,
                scene: &mut self.world,
                assets: &f.assets,
                collision_binding: &f.collision,
                resources: &f.motion,
                health: &f.motion.health,
                tag_items: None,
                block_registries: None,
                loop_context: crate::test_resources::server_loop_context(),
                damage_hooks: &crate::health::DamageHooks::NONE,
            }
            .replayed_tick(keys, sprinting)
        }
    }
}

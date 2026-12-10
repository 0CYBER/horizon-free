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

use super::excuse;
use super::record::{Change, Record, Worn};

/// The layout of the file. A build reads only its own.
pub const FORMAT: u32 = 3;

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
    Judged(i32, Option<(f32, bool)>),
    Launched(u8, bool),
    Released,
    Changed(u64, Change),
    Wore(Worn),
    Start(Worn),
    MadeAnew,
    ChangedNear(u64, [i32; 3]),
    EntityGone(u64),
    Teleported([f64; 3], bool),
    Clear,
    /// More calls came between two turns than the log keeps: the ones after it are gone.
    Lost,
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
            Self::Judged(sequence, slowed) => record.judged(*sequence, *slowed),
            Self::Launched(level, lift) => record.launched(*level, *lift),
            Self::Released => record.released(),
            Self::Changed(tick, change) => record.changed(*tick, *change),
            Self::Wore(worn) => record.wore(worn.clone()),
            Self::Start(worn) => record.start(worn.clone()),
            Self::MadeAnew => record.made_anew(),
            Self::ChangedNear(tick, pos) => record.changed_near(*tick, *pos),
            Self::EntityGone(tick) => record.entity_gone(*tick),
            Self::Teleported(at, kept) => record.teleported(*at, *kept),
            Self::Clear => record.clear(),
            Self::Lost => {}
        }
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
    /// Still on its loading screen; a firework attached to it; the server's glide flag; its
    /// riptide spin's ticks.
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

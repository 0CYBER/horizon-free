//! The anticheat's flag-window recorder (docs/anticheat.md, `[anticheat.recorder]`): while it is on,
//! each player's last seconds of replay turns are kept, and any flag (or a sample of clean play)
//! writes them out as a window file ([`crate::lan::prediction::window`]) that a later build plays
//! again to see whether it flags the same ticks.
//!
//! It runs on a server with players: off by default, memory per player capped, nothing written on
//! the game's thread (a full queue drops the window and counts it), a disk too full or a day's
//! quota spent stops the writes, old files are deleted, and a failure of its own only logs, once.

use super::guest::Guest;
use super::prediction::record::Record;
use super::prediction::turn::{Turn, Turned, turn};
use super::prediction::window::{
    self, BlockName, Blocks, CombatEvent, CombatEventKind, CombatantState, CombatantsSnapshot,
    CrystalState, EXTENSION, EquipSwapCause, Excuse, Flag, Keyframe, Participant, Step, Sync,
    Window,
};
use super::prediction::{Over, Replay};
use crate::fast_hash::{FxHashMap, FxHashSet};
use crate::motion::PlayerMotion;
use crate::sprint::Keys;
use horizon_anticheat::RecorderConfig;
use horizon_core::geometry::{Aabb, Vec3};
use std::cell::Cell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant, SystemTime};

/// Server ticks a second.
const TICKS: u64 = 20;

/// Server ticks between two keyframes of a player's turns: a window starts at one.
pub const KEYFRAME_TICKS: u64 = 5 * TICKS;

/// The most bytes one player's turns may hold, keyframes included.
pub const RING_BYTES: usize = 8 << 20;

/// The most bytes the flags of a player's windows still to be made hold; later flags aren't kept.
const FLAG_BYTES: usize = RING_BYTES / 8;

/// Block changes kept for the windows' blocks, anywhere in any level: those older than every
/// ring's first keyframe go, and the oldest beyond this many.
pub const WRITES_KEPT: usize = 1 << 19;

/// Chunks put in whole kept the same way; more and all are forgotten.
const LOADS_KEPT: usize = 1 << 16;

/// Windows waiting for the writer; one more is dropped.
pub const QUEUED: usize = 16;

/// How long another player stays in a player's recent-combatant set (15 seconds).
pub const COMBAT_RECENT_TICKS: u64 = 15 * TICKS;

/// How long after a combat event nearby combatants are sampled at full 20 Hz (5 seconds).
const COMBAT_HIGH_HZ_TICKS: u64 = 5 * TICKS;

/// Blocks kept around crystal place/detonate and PvP attack coordinates.
const COMBAT_ACROSS: i32 = 5;
const COMBAT_BELOW: i32 = 3;
const COMBAT_ABOVE: i32 = 4;

/// Maximum recent combatants tracked per ring and per window header.
const MAX_PARTICIPANTS: usize = 32;
/// Sealed windows one player keeps waiting to be written; the oldest go first.
const MAX_SEALED: usize = 4;

/// Unique monotonic fight ID generator (seeded from epoch micros on first use).
fn next_fight_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let cur = NEXT.load(Ordering::Relaxed);
    if cur == 0 {
        let seed = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(1, |d| (d.as_micros() as u64).max(1));
        let _ = NEXT.compare_exchange(0, seed, Ordering::Relaxed, Ordering::Relaxed);
    }
    NEXT.fetch_add(1, Ordering::Relaxed).max(1)
}

/// The longest a server's stop waits for the writer to write the windows it holds.
pub const STOP_WAIT: Duration = Duration::from_secs(2);

/// How often the writer deletes the windows past their retention.
const SWEEP_EVERY: Duration = Duration::from_secs(3_600);

/// A partial file older than this is a write that never finished (the server stopped in it).
const STALE_PART: Duration = Duration::from_secs(3_600);

/// The most blocks a window's box takes around the path (an elytra flight of a minute).
const BOX_BLOCKS: usize = 100_000;

/// How many entries a stop takes between looks at its deadline, in each pass over a list.
const BATCH: usize = 4_096;

/// Whether `deadline`, if any, has passed.
fn past(deadline: Option<Instant>) -> bool {
    deadline.is_some_and(|t| Instant::now() >= t)
}

/// The farthest the replay's body is followed in one tick, in blocks along an axis.
const WAY_BLOCKS: f64 = 256.0;

/// Blocks around each place of the path kept: across, and below and above the feet.
const ACROSS: i32 = 3;
const BELOW: i32 = 3;
const ABOVE: i32 = 4;

/// The keyframe and the turns after it.
struct Segment {
    keyframe: Keyframe,
    /// Turns can't be played across it: the record's calls before it were lost, the player
    /// changed level, or its replay was dropped.
    reset: bool,
    data: Vec<u8>,
    /// Each turn's place, tick, and where the player was (the server's position and the last tick
    /// it played), after an entry of the same place and tick for each place the replay's body
    /// went through or its collisions looked.
    turns: Vec<(u64, u64, [[f64; 3]; 2])>,
    /// Supports the replay's body kept from elsewhere, each turn's place, tick and block.
    supports: Vec<(u64, u64, [i32; 3])>,
    /// Combat focus blocks (crystal place/detonate, PvP attacks) whose surrounding combat box
    /// is included in the window's block snapshot.
    combat_points: Vec<(u64, u64, [i32; 3])>,
    /// The sequence of the last combat entry: block changes are kept up to it.
    tail: u64,
    /// A turn's body went farther in a tick than its way is followed, or its collisions looked
    /// through more than a window's box holds: its blocks aren't all known.
    gap: bool,
}

/// A window being recorded.
#[derive(Clone, Debug, PartialEq)]
pub struct Open {
    pub trigger: String,
    pub trigger_tick: u64,
    /// Its first tick, and the tick after which it is written.
    pub start: u64,
    pub until: u64,
    pub flags: Vec<Flag>,
    /// Correlates co-triggered participant windows from the same PvP incident/death.
    pub fight_id: Option<u64>,
    /// Involved players observed in this window.
    pub participants: Vec<Participant>,
    /// Where among the turns its player left the level it was in: it ends before.
    pub sealed: Option<u64>,
    /// Where among the turns its player's replay was last dropped, before it opened (a new
    /// player): it starts no earlier.
    pub from: Option<u64>,
}

/// One player's last turns.
struct Ring {
    uuid: u128,
    name: String,
    entity_id: i32,
    dim: String,
    segments: VecDeque<Segment>,
    /// What the segments hold, and the flags of the windows still to be made.
    bytes: usize,
    flag_bytes: usize,
    /// The attributes the last turn wrote, which the next one writes only if they changed.
    attributes: Vec<u8>,
    turns: u64,
    open: Option<Open>,
    /// Windows whose player left the level they were in, with that level: made with its blocks
    /// at the next tick's end.
    sealed: Vec<(String, Open)>,
    /// Sealed windows dropped over [`MAX_SEALED`], not yet counted as unmade.
    dropped: u64,
    /// The last turn left the player a replay.
    replayed: bool,
    /// Where among the turns the game last dropped the player's replay.
    anew: Option<u64>,
    /// The game dropped the player's replay, and no turn of the player's has been kept since: a
    /// window open is the new player's.
    pending: bool,
    /// Last recorded (health, absorption) for deduplicated HealthChange events.
    last_vitals: Option<(f32, f32)>,
    /// Last recorded [head, chest, legs, feet, offhand] for deduplicated EquipSwap events.
    last_equip: Option<[Option<(String, u16)>; 5]>,
    /// Server tick of the most recent combat event on this ring.
    last_combat_tick: Option<u64>,
    /// Server tick of the most recent hit between players or crystal action: an attack
    /// attempt or other damage is not one.
    last_pvp_tick: Option<u64>,
    /// Server tick of the most recent nearby-combatants snapshot on this ring.
    last_combatants_tick: Option<u64>,
    /// Recent involved players `(last_tick, participant)` for PvP-death participant fan-out.
    recent_combatants: Vec<(u64, Participant)>,
}

/// What a segment holds for each turn's place besides its bytes.
const PLACE_BYTES: usize = std::mem::size_of::<(u64, u64, [[f64; 3]; 2])>();
/// And for each support.
const SUPPORT_BYTES: usize = std::mem::size_of::<(u64, u64, [i32; 3])>();
/// And for each combat focus block.
const COMBAT_POINT_BYTES: usize = std::mem::size_of::<(u64, u64, [i32; 3])>();

/// What a window's flags hold.
fn flag_bytes(flags: &[Flag]) -> usize {
    flags
        .iter()
        .map(|f| std::mem::size_of::<Flag>() + f.check.len())
        .sum()
}

/// Blocks from and to, both kept, along x, y and z.
type Cells = [[i32; 2]; 3];

/// The blocks a window keeps around a place of its path in block `c`.
fn margin(c: [i32; 3]) -> Cells {
    [
        [c[0].saturating_sub(ACROSS), c[0].saturating_add(ACROSS)],
        [c[1].saturating_sub(BELOW), c[1].saturating_add(ABOVE)],
        [c[2].saturating_sub(ACROSS), c[2].saturating_add(ACROSS)],
    ]
}

/// The blocks a collision scan of `read` visits (`BlockCollisionScan`: a block past each side,
/// for shapes taller than theirs); None for a box no window can hold.
fn scanned(read: Aabb) -> Option<Cells> {
    let (min, max) = (read.min_position(), read.max_position());
    let cell = |v: f64, by: f64, out: i32| {
        // Far past any world border: no block of it is kept.
        (v.abs() < 1e9).then(|| (v + by).floor() as i32 + out)
    };
    Some([
        [cell(min.x, -1e-7, -1)?, cell(max.x, 1e-7, 1)?],
        [cell(min.y, -1e-7, -1)?, cell(max.y, 1e-7, 1)?],
        [cell(min.z, -1e-7, -1)?, cell(max.z, 1e-7, 1)?],
    ])
}

/// Whether the blocks `a` are all in `b` or `c`: what of `a` lies outside `b`, a slab at a time,
/// is in `c`.
fn covered(a: &Cells, b: &Cells, c: &Cells) -> bool {
    let within = |a: &Cells, b: &Cells| (0..3).all(|i| b[i][0] <= a[i][0] && a[i][1] <= b[i][1]);
    let mut rest = *a;
    for i in 0..3 {
        if rest[i][0] < b[i][0] {
            let mut slab = rest;
            slab[i][1] = slab[i][1].min(b[i][0] - 1);
            if !within(&slab, c) {
                return false;
            }
            rest[i][0] = b[i][0];
        }
        if rest[i][1] > b[i][1] {
            let mut slab = rest;
            slab[i][0] = slab[i][0].max(b[i][1] + 1);
            if !within(&slab, c) {
                return false;
            }
            rest[i][1] = b[i][1];
        }
        if rest[i][0] > rest[i][1] {
            return true;
        }
    }
    true
}

impl Ring {
    fn new(uuid: u128, name: &str, dim: &str) -> Self {
        Self {
            uuid,
            name: name.to_owned(),
            entity_id: 0,
            dim: dim.to_owned(),
            segments: VecDeque::new(),
            bytes: 0,
            flag_bytes: 0,
            attributes: Vec::new(),
            turns: 0,
            open: None,
            sealed: Vec::new(),
            dropped: 0,
            replayed: false,
            anew: None,
            pending: false,
            last_vitals: None,
            last_equip: None,
            last_combat_tick: None,
            last_pvp_tick: None,
            last_combatants_tick: None,
            recent_combatants: Vec::new(),
        }
    }

    /// Everything it holds.
    fn held(&self) -> usize {
        let names: usize = self
            .open
            .iter()
            .chain(self.sealed.iter().map(|s| &s.1))
            .flat_map(|open| &open.participants)
            .map(|p| std::mem::size_of::<Participant>() + p.name.len())
            .sum();
        self.bytes + self.flag_bytes + names
    }

    /// A window to be made is taken away.
    fn made(&mut self, open: &Open) {
        self.flag_bytes = self.flag_bytes.saturating_sub(flag_bytes(&open.flags));
    }

    /// The player's turn, at `seq` among the turns, is in level `dim`: the window open in the one
    /// it left is sealed there. Whether it changed level.
    fn enter(&mut self, dim: &str, seq: u64) -> bool {
        if self.dim == dim {
            return false;
        }
        // One opened after the replay was dropped there is the new player's, in this level.
        if !self.pending {
            self.seal(seq);
        }
        self.dim = dim.to_owned();
        self.forget_fights();
        true
    }

    /// The window open ends before the turn at `seq` among the turns.
    fn seal(&mut self, seq: u64) {
        if let Some(mut open) = self.open.take() {
            open.sealed = Some(seq);
            self.sealed.push((self.dim.clone(), open));
            if self.sealed.len() > MAX_SEALED {
                let (_, oldest) = self.sealed.remove(0);
                self.made(&oldest);
                self.dropped += 1;
            }
        }
    }

    /// The player left the fight: it respawned or changed level.
    fn forget_fights(&mut self) {
        self.recent_combatants.clear();
        self.last_combat_tick = None;
        self.last_pvp_tick = None;
    }

    /// The earliest tick a window still to be made starts at, else `otherwise`.
    fn needs(&self, otherwise: u64) -> u64 {
        self.open
            .iter()
            .chain(self.sealed.iter().map(|s| &s.1))
            .map(|o| o.start)
            .min()
            .unwrap_or(otherwise)
    }

    fn keyframe(&mut self, keyframe: Keyframe, reset: bool) {
        self.bytes += keyframe.len();
        self.segments.push_back(Segment {
            keyframe,
            reset,
            data: Vec::new(),
            turns: Vec::new(),
            supports: Vec::new(),
            combat_points: Vec::new(),
            tail: 0,
            gap: false,
        });
    }

    /// Whether an incident may open or extend a window: one new incident window per
    /// player-minute, noted in `incidents` (by player, so it goes with them to another
    /// region). An open window always goes on.
    fn may_open(&self, incidents: &Mutex<Incidents>) -> bool {
        self.open.is_some()
            || incidents
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .admit(self.uuid)
    }

    /// A combat focus block (crystal place/detonate, attack) whose surrounding box is kept.
    fn combat_point(&mut self, seq: u64, tick: u64, cell: [i32; 3]) {
        if let Some(s) = self.segments.back_mut()
            && s.combat_points.last().is_none_or(|l| l.2 != cell)
        {
            s.combat_points.push((seq, tick, cell));
            self.bytes += COMBAT_POINT_BYTES;
        }
    }

    /// Records another player as recently involved in combat with this player.
    fn note_combatant(&mut self, tick: u64, participant: Participant) {
        if participant.uuid == self.uuid {
            return;
        }
        let cutoff = tick.saturating_sub(COMBAT_RECENT_TICKS);
        self.recent_combatants.retain(|(t, _)| *t >= cutoff);
        if let Some(existing) = self
            .recent_combatants
            .iter_mut()
            .find(|(_, p)| p.uuid == participant.uuid)
        {
            existing.0 = tick;
            if existing.1.name != participant.name && !participant.name.is_empty() {
                existing.1.name = participant.name.clone();
            }
        } else {
            if self.recent_combatants.len() >= MAX_PARTICIPANTS
                && let Some((idx, _)) = self
                    .recent_combatants
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, (t, _))| *t)
            {
                self.recent_combatants.remove(idx);
            }
            self.recent_combatants.push((tick, participant.clone()));
        }
        if let Some(open) = self.open.as_mut() {
            merge_participants(&mut open.participants, std::slice::from_ref(&participant));
        }
    }

    /// Self plus recent combatants within [`COMBAT_RECENT_TICKS`].
    fn recent_participants(&self, tick: u64) -> Vec<Participant> {
        let cutoff = tick.saturating_sub(COMBAT_RECENT_TICKS);
        let mut out = vec![Participant {
            uuid: self.uuid,
            name: self.name.clone(),
            entity_id: self.entity_id,
        }];
        for (t, p) in &self.recent_combatants {
            if *t >= cutoff {
                merge_participants(&mut out, std::slice::from_ref(p));
            }
        }
        out
    }

    /// A support the replay's body kept from elsewhere in a turn: its block alone, for the window.
    fn support(&mut self, seq: u64, tick: u64, cell: [i32; 3]) {
        if let Some(s) = self.segments.back_mut()
            && s.supports.last().is_none_or(|l| l.2 != cell)
        {
            s.supports.push((seq, tick, cell));
            self.bytes += SUPPORT_BYTES;
        }
    }

    /// Whether the next turn starts a segment.
    fn wants_keyframe(&self, tick: u64) -> bool {
        self.segments
            .back()
            .is_none_or(|s| tick.saturating_sub(s.keyframe.tick) >= KEYFRAME_TICKS)
    }

    fn push(&mut self, seq: u64, tick: u64, at: [[f64; 3]; 2], bytes: &[u8]) {
        if let Some(s) = self.segments.back_mut() {
            s.data.extend_from_slice(bytes);
            s.turns.push((seq, tick, at));
            self.bytes += bytes.len() + PLACE_BYTES;
        }
    }

    /// A place the replay's body went through in a turn, for the window's box.
    fn pass(&mut self, seq: u64, tick: u64, at: [f64; 3]) {
        if let Some(s) = self.segments.back_mut() {
            s.turns.push((seq, tick, [at; 2]));
            self.bytes += PLACE_BYTES;
        }
    }

    /// A box a collision of the replay's body in a turn looked through for blocks: places far
    /// enough apart that the blocks kept around them cover it, unless those around its run's ends
    /// (`ends`) do. Too big for a window's box, its blocks aren't all known.
    fn read(&mut self, seq: u64, tick: u64, read: Aabb, ends: &[Cells; 2]) {
        let Some(cells) = scanned(read) else {
            if let Some(s) = self.segments.back_mut() {
                s.gap = true;
            }
            return;
        };
        if covered(&cells, &ends[0], &ends[1]) {
            return;
        }
        let blocks = cells.iter().try_fold(1i64, |n, &[lo, hi]| {
            n.checked_mul(i64::from(hi) - i64::from(lo) + 1)
        });
        if blocks.is_none_or(|b| b > BOX_BLOCKS as i64) {
            if let Some(s) = self.segments.back_mut() {
                s.gap = true;
            }
            return;
        }
        let spaced = |[lo, hi]: [i32; 2], below: i32, above: i32| {
            (lo + below..)
                .step_by((below + above + 1) as usize)
                .take_while(move |c| c - below <= hi)
        };
        for x in spaced(cells[0], ACROSS, ACROSS) {
            for y in spaced(cells[1], BELOW, ABOVE) {
                for z in spaced(cells[2], ACROSS, ACROSS) {
                    self.pass(seq, tick, [x, y, z].map(|v| f64::from(v) + 0.5));
                }
            }
        }
    }

    /// The replay's body went `from` `to` in one of its runs: the places a block apart along the
    /// way, those in a block the last one wasn't in (`last`).
    fn way(&mut self, seq: u64, tick: u64, [from, to]: [[f64; 3]; 2], last: &mut [i32; 3]) {
        let d: [f64; 3] = std::array::from_fn(|i| to[i] - from[i]);
        let blocks = d.iter().fold(0.0, |m: f64, v| m.max(v.abs())).ceil();
        let steps = if blocks <= WAY_BLOCKS {
            blocks.max(1.0)
        } else {
            // Farther than any body goes in a tick (or not a number): its ends only.
            if let Some(s) = self.segments.back_mut() {
                s.gap = true;
            }
            1.0
        };
        let mut k = 0.0;
        while k <= steps {
            let p: [f64; 3] = std::array::from_fn(|i| from[i] + d[i] * (k / steps));
            let cell = p.map(|v| v.floor() as i32);
            if cell != *last {
                self.pass(seq, tick, p);
                *last = cell;
            }
            k += 1.0;
        }
    }

    fn push_combat(&mut self, seq: u64, bytes: &[u8]) {
        if let Some(s) = self.segments.back_mut() {
            s.tail = seq;
        }
        self.push_excuse(bytes);
    }

    fn push_excuse(&mut self, bytes: &[u8]) {
        if let Some(s) = self.segments.back_mut() {
            s.data.extend_from_slice(bytes);
            self.bytes += bytes.len();
        }
    }

    /// Drops what no window can start from any more: the segments before the last keyframe at or
    /// before `keep` (the earliest tick a window may need), and the oldest beyond `most` bytes,
    /// the last too if it alone is (the next turn starts anew from a keyframe).
    fn trim(&mut self, keep: u64, most: usize) {
        while !self.segments.is_empty()
            && (self.held() > most
                || self
                    .segments
                    .get(1)
                    .is_some_and(|s| s.keyframe.tick <= keep))
        {
            let s = self.segments.pop_front().expect("one");
            self.bytes -= s.keyframe.len()
                + s.data.len()
                + s.turns.len() * PLACE_BYTES
                + s.supports.len() * SUPPORT_BYTES
                + s.combat_points.len() * COMBAT_POINT_BYTES;
        }
    }

    /// A flag (or a sample) at `tick`: a window opens, or the open one goes on for `after` more
    /// ticks, at most `most` after its start. Whether the flag was kept: not past [`FLAG_BYTES`].
    fn trigger(
        &mut self,
        trigger: &str,
        tick: u64,
        config: &RecorderConfig,
        flag: Option<Flag>,
    ) -> bool {
        self.trigger_with(trigger, tick, config, flag, None, &[])
    }

    /// Opens or extends the ring's window, optionally attaching a `fight_id` and `participants`.
    fn trigger_with(
        &mut self,
        trigger: &str,
        tick: u64,
        config: &RecorderConfig,
        flag: Option<Flag>,
        fight_id: Option<u64>,
        participants: &[Participant],
    ) -> bool {
        let before = u64::from(config.before_seconds) * TICKS;
        let after = u64::from(config.after_seconds) * TICKS;
        let most = u64::from(config.max_seconds) * TICKS;
        let recent = self.recent_participants(tick);
        let open = self.open.get_or_insert_with(|| Open {
            trigger: trigger.to_owned(),
            trigger_tick: tick,
            start: tick.saturating_sub(before),
            until: tick + after,
            flags: Vec::new(),
            fight_id,
            participants: Vec::new(),
            sealed: None,
            from: self.anew,
        });
        open.until = (tick + after).min(open.start + most).max(open.until);
        if open.fight_id.is_none() && fight_id.is_some() {
            open.fight_id = fight_id;
        }
        // The incident's own players first: a full header drops the others.
        if !participants.is_empty() || fight_id.is_some() || recent.len() > 1 {
            merge_participants(&mut open.participants, participants);
            merge_participants(&mut open.participants, &recent);
        }
        let Some(flag) = flag else {
            return true;
        };
        let bytes = flag_bytes(std::slice::from_ref(&flag));
        if self.flag_bytes + bytes > FLAG_BYTES {
            return false;
        }
        self.flag_bytes += bytes;
        open.flags.push(flag);
        true
    }

    /// The window's keyframe, turns and path: from the last keyframe at or before its start (or
    /// the first kept), after the last break before its trigger, up to the next break. The path is
    /// each turn's place among the turns, tick, and where the player was.
    /// Last, whether a turn's way went farther than it was followed.
    fn take(&self, open: &Open) -> Option<Taken> {
        let segments = &self.segments;
        // A window sealed in the level its player left has nothing from the next one, even a
        // turn of its trigger's tick.
        let len = open.sealed.map_or(segments.len(), |seq| {
            segments.partition_point(|s| s.keyframe.seq < seq)
        });
        let mut first = segments
            .iter()
            .take(len)
            .rposition(|s| s.keyframe.tick <= open.start)
            .unwrap_or(0);
        if let Some(reset) = segments
            .iter()
            .enumerate()
            .take(len)
            .skip(first + 1)
            .filter(|(_, s)| s.reset && s.keyframe.tick <= open.trigger_tick)
            .map(|(i, _)| i)
            .next_back()
        {
            first = reset;
        }
        // Opened after the player's replay was dropped: nothing of the old player's.
        if let Some(from) = open.from {
            first = first.max(segments.partition_point(|s| s.keyframe.seq < from));
        }
        let end = segments
            .iter()
            .enumerate()
            .take(len)
            .skip(first + 1)
            .find(|(_, s)| s.reset)
            .map_or(len, |(i, _)| i);
        let taken = segments.range(first..end);
        let keyframe = segments.get(first)?.keyframe.clone();
        let mut data = Vec::new();
        let mut path = Vec::new();
        let mut last = keyframe.seq;
        let mut gap = false;
        let mut supports = Vec::new();
        let mut combat_points = Vec::new();
        for s in taken {
            gap |= s.gap;
            data.extend_from_slice(&s.data);
            supports.extend_from_slice(&s.supports);
            combat_points.extend_from_slice(&s.combat_points);
            for &(seq, tick, at) in &s.turns {
                path.extend(at.map(|p| (seq, tick, p)));
                last = seq;
            }
            last = last.max(s.tail);
        }
        (!path.is_empty()).then_some(Taken {
            keyframe,
            data,
            path,
            last,
            gap,
            supports,
            combat_points,
        })
    }
}

struct Taken {
    keyframe: Keyframe,
    data: Vec<u8>,
    path: Vec<(u64, u64, [f64; 3])>,
    last: u64,
    gap: bool,
    supports: Vec<(u64, u64, [i32; 3])>,
    combat_points: Vec<(u64, u64, [i32; 3])>,
}

fn merge_participants(dst: &mut Vec<Participant>, src: &[Participant]) {
    for p in src {
        if let Some(existing) = dst.iter_mut().find(|e| e.uuid == p.uuid) {
            if existing.name.is_empty() && !p.name.is_empty() {
                existing.name = p.name.clone();
            }
            if existing.entity_id == 0 && p.entity_id != 0 {
                existing.entity_id = p.entity_id;
            }
        } else if dst.len() < MAX_PARTICIPANTS {
            dst.push(p.clone());
        }
    }
}

/// A block written in a level: when among the turns, where, and its state before and after.
#[derive(Clone, Copy, Debug)]
struct BlockWrite {
    seq: u64,
    dim: u16,
    at: [i32; 3],
    old: u32,
    new: u32,
}

/// A level the windows due at a tick's end may be made in.
pub struct Level<'a> {
    pub dim: &'a str,
    pub world: &'a crate::world::World,
}

/// Details of a PvP or end-crystal death recorded into correlated participant windows.
pub struct PvpDeath<'a> {
    pub victim_conn: u32,
    pub tick: u64,
    pub pos: [f64; 3],
    pub killer_uuid: Option<u128>,
    pub killer_entity: Option<i32>,
    pub damage_type: &'a str,
    pub nearby_conns: &'a [u32],
}

/// When each player's last incident window opened. The server's recorders share it, so its
/// times are the server's one monotonic clock: each region counts its own ticks.
#[derive(Default)]
struct Incidents {
    last: FxHashMap<u128, Instant>,
    swept: Option<Instant>,
    /// Set ahead by tests.
    #[cfg(test)]
    ahead: Duration,
}

impl Incidents {
    fn now(&self) -> Instant {
        #[cfg(test)]
        return Instant::now() + self.ahead;
        #[cfg(not(test))]
        Instant::now()
    }

    /// Notes a new window of player `uuid`, unless one opened within the last minute.
    fn admit(&mut self, uuid: u128) -> bool {
        let now = self.now();
        if self.last.get(&uuid).is_some_and(|&last| recent(now, last)) {
            return false;
        }
        self.last.insert(uuid, now);
        true
    }

    /// Drops the times that limit nothing any more, once a second between all the recorders.
    fn sweep(&mut self) {
        let now = self.now();
        if self
            .swept
            .is_none_or(|at| now.saturating_duration_since(at) >= Duration::from_secs(1))
        {
            self.last.retain(|_, &mut at| recent(now, at));
            self.swept = Some(now);
        }
    }
}

/// Whether `at` is within the minute before `now`.
fn recent(now: Instant, at: Instant) -> bool {
    now.saturating_duration_since(at) < Duration::from_secs(60)
}

/// The recorder (one per server, in [`super::anticheat::Anticheat`]).
pub struct Recorder {
    config: RecorderConfig,
    /// The server's `[anticheat]` section, written in each window's header.
    settings: String,
    dir: PathBuf,
    rings: FxHashMap<u32, Ring>,
    /// The order of turns and block writes.
    seq: u64,
    writes: VecDeque<BlockWrite>,
    /// Each level's (by `dims`): its writes before this place were lost (the log or the world's
    /// list was full, or the list was off).
    writes_lost: Vec<u64>,
    /// Chunks put in whole (loaded, or replaced), with the place they last were: what changed
    /// there before has no write in the log.
    lost: FxHashMap<(u16, i32, i32), u64>,
    dims: Vec<String>,
    writer: Option<Arc<SyncSender<Window>>>,
    /// Region recorders must never hold the server writer open during shutdown.
    region_writer: Option<Weak<SyncSender<Window>>>,
    /// Hung up when the writer thread ends.
    written: Option<Receiver<()>>,
    /// Windows dropped because the writer was behind.
    pub dropped: u64,
    /// Windows handed to the writer.
    pub sent: u64,
    /// Windows not made: their level was gone, or the server's stop ran out of time.
    pub unmade: u64,
    /// Flags not kept in their window, past [`FLAG_BYTES`].
    pub flags_cut: u64,
    /// The tick a window was last made at: one a tick, whatever the levels.
    made: Option<u64>,
    /// The tick the load markers were last pruned at.
    pruned: u64,
    /// When each player's last incident window opened, shared by the server's recorders.
    incidents: Arc<Mutex<Incidents>>,
    spare: Spare,
    /// Something of its own went wrong, or the server stopped: it records nothing more.
    broken: bool,
}

/// Buffers each turn takes and gives back: its bytes, the record's calls, the ticks it played,
/// what it read of the server's copy of the player, its attributes, where the replay's body went
/// in each of its runs, and where their collisions looked.
#[derive(Default)]
struct Spare {
    bytes: window::codec::W,
    ops: Vec<window::Op>,
    played: Vec<super::prediction::Played>,
    sync: Sync,
    attributes: window::codec::W,
    ways: Vec<Way>,
    reads: Vec<Aabb>,
    supports: Vec<[i32; 3]>,
}

/// Where the replay's body went in one of its runs, and the end of its collisions' boxes among
/// the turn's.
type Way = ([[f64; 3]; 2], usize);

/// Turns of `g`'s replay since the server's last tick, with the recorder's account of them when
/// one runs: what `Game::guest_replay` calls for each guest.
pub fn play_turn(
    g: &mut Guest,
    recorder: Option<&mut Recorder>,
    dim: &str,
    inputs: Turn,
    tick: u64,
    mod_boxes: &[Aabb],
    run: impl FnMut(&mut PlayerMotion, Keys, bool) -> crate::Result<()>,
) -> Option<Over> {
    match recorder {
        Some(recorder) if !recorder.broken => recorder.turn(g, dim, inputs, tick, mod_boxes, run),
        _ => {
            let (Some(record), Some(server)) = (g.record.as_deref_mut(), g.motion.as_deref())
            else {
                return None;
            };
            // A recorder turned off leaves no log growing.
            record.stop_log();
            turn(record, &mut g.replay, server, inputs, run).0
        }
    }
}

impl Recorder {
    /// A recorder writing to `config.dir` (relative to the server's folder). `settings` is the
    /// server's `[anticheat]` section.
    pub fn new(config: RecorderConfig, settings: String) -> Self {
        Self {
            dir: PathBuf::from(&config.dir),
            config,
            settings,
            rings: FxHashMap::default(),
            seq: 0,
            writes: VecDeque::new(),
            writes_lost: Vec::new(),
            lost: FxHashMap::default(),
            dims: Vec::new(),
            writer: None,
            region_writer: None,
            written: None,
            dropped: 0,
            sent: 0,
            unmade: 0,
            flags_cut: 0,
            made: None,
            pruned: 0,
            incidents: Default::default(),
            spare: Spare::default(),
            broken: false,
        }
    }

    pub(super) fn for_region(&self) -> Self {
        let mut region = Self::new(self.config.clone(), self.settings.clone());
        region.region_writer = self
            .writer
            .as_ref()
            .map(Arc::downgrade)
            .or_else(|| self.region_writer.clone());
        region.broken = self.broken || region.region_writer.is_none();
        region.incidents = Arc::clone(&self.incidents);
        region
    }

    /// Whether it records: what the game's excuse rules read is wanted only then.
    pub fn recording(&self) -> bool {
        !self.broken
    }

    /// The game dropped guest `conn`'s replay (a new player): the window open on the old one ends
    /// there, and a flag after opens one of its own, from the keyframe the next turn takes.
    pub fn replay_dropped(&mut self, conn: u32) {
        if self.broken {
            return;
        }
        if let Some(ring) = self.rings.get_mut(&conn) {
            ring.seal(self.seq);
            (ring.anew, ring.pending) = (Some(self.seq), true);
            ring.forget_fights();
            let left = ring.uuid;
            for other in self.rings.values_mut() {
                other.recent_combatants.retain(|(_, p)| p.uuid != left);
            }
        }
    }

    /// A recorder whose windows go to `send` instead of a writer thread (tests).
    pub fn with_sender(config: RecorderConfig, send: SyncSender<Window>) -> Self {
        let mut r = Self::new(config, String::new());
        r.writer = Some(Arc::new(send));
        r
    }

    /// Something of its own failed: it is logged once, and the recorder records nothing more.
    fn fail(&mut self, what: &str) {
        if !self.broken {
            log::warn!("anticheat recorder stopped: {what}");
        }
        self.broken = true;
        self.rings.clear();
        self.writes.clear();
    }

    fn dim(&mut self, dim: &str) -> u16 {
        match self.dims.iter().position(|d| d == dim) {
            Some(i) => i as u16,
            None => {
                self.dims.push(dim.to_owned());
                self.writes_lost.push(0);
                (self.dims.len() - 1) as u16
            }
        }
    }

    /// [`play_turn`] for a recorder that runs.
    fn turn(
        &mut self,
        g: &mut Guest,
        dim: &str,
        inputs: Turn,
        tick: u64,
        mod_boxes: &[Aabb],
        mut run: impl FnMut(&mut PlayerMotion, Keys, bool) -> crate::Result<()>,
    ) -> Option<Over> {
        let (Some(record), Some(server)) = (g.record.as_deref_mut(), g.motion.as_deref()) else {
            return None;
        };
        let before = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.before_turn(
                g.conn,
                g.uuid,
                &g.name,
                g.entity_id,
                dim,
                tick,
                record,
                g.replay.as_deref(),
                server,
            )
        }));
        let Ok(sync) = before else {
            record.stop_log();
            self.fail("a turn could not be kept");
            return turn(record, &mut g.replay, server, inputs, run).0;
        };
        // The blocks the replay reads are along its body's way, which needn't be where the client
        // said it went (the first tick after a teleport starts where it took the player), and
        // where its collisions looked, which needn't be along the way (a wall stops one axis of
        // a fast move and the other goes on).
        let mut ways = std::mem::take(&mut self.spare.ways);
        let mut reads = std::mem::take(&mut self.spare.reads);
        let mut supports = std::mem::take(&mut self.spare.supports);
        ways.clear();
        reads.clear();
        supports.clear();
        let mut mod_area: Option<Aabb> = None;
        let traced = |body: &mut PlayerMotion, keys, sprinting| {
            let from = body.position;
            if !mod_boxes.is_empty() {
                let bounds = body.bounds();
                mod_area = Some(mod_area.map_or(bounds, |a| a.union_bounds(bounds)));
            }
            // A support the body still has from where it was (a teleport, a respawn): a client
            // whose support's chunk isn't loaded falls at a tenth a tick, so the window has it.
            if let Some(s) = body.ground.supporting_block {
                let c = [from.x, from.y, from.z].map(|v| v.floor() as i32);
                if (s.x - c[0]).abs() > 1
                    || (s.z - c[2]).abs() > 1
                    || !(-2..=0).contains(&(s.y - c[1]))
                {
                    supports.push([s.x, s.y, s.z]);
                }
            }
            body.collision_reads = Some(std::mem::take(&mut reads));
            let ran = run(body, keys, sprinting);
            if let Some(area) = &mut mod_area {
                *area = area.union_bounds(body.bounds());
            }
            reads = body.collision_reads.take().unwrap_or_default();
            ways.push(([from, body.position].map(|p| [p.x, p.y, p.z]), reads.len()));
            ran
        };
        let (over, turned) = turn(record, &mut g.replay, server, inputs, traced);
        if let Some(ring) = self.rings.get_mut(&g.conn) {
            ring.replayed = g.replay.is_some();
        }
        let (ops, sync) = sync;
        let after = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // Keep the movement sweeps and the corner columns plus their adjacent cells,
            // not every mod box in the level. This covers all guesses, not just the winner.
            let mod_boxes = mod_area.map_or_else(Vec::new, |area| {
                let reach = reads
                    .iter()
                    .copied()
                    .fold(area, Aabb::union_bounds)
                    .inflate(Vec3::new(2.0, 2.0, 2.0));
                mod_boxes
                    .iter()
                    .copied()
                    .filter(|b| b.intersects(reach))
                    .collect()
            });
            let step = Step {
                seq: self.seq,
                tick,
                ops,
                turn: inputs,
                sync,
                mod_boxes,
                server: turned.fresh.then(|| {
                    let mut w = window::codec::W::default();
                    window::codec::put_body(&mut w, server);
                    w.0
                }),
                over,
                turned,
                played: played(
                    g.replay.as_deref(),
                    turned,
                    std::mem::take(&mut self.spare.played),
                ),
                excuse: None,
            };
            self.after_turn(g.conn, g.uuid, tick, &step, &ways, &reads, &supports);
            (self.spare.ops, self.spare.played, self.spare.sync) =
                (step.ops, step.played, step.sync);
            (self.spare.ways, self.spare.reads, self.spare.supports) = (ways, reads, supports);
        }));
        if after.is_err() {
            record.stop_log();
            self.fail("a turn could not be kept");
        }
        over
    }

    /// Before a turn: the record's calls since the last one, and a keyframe when one is due.
    fn before_turn(
        &mut self,
        conn: u32,
        uuid: u128,
        name: &str,
        entity_id: i32,
        dim: &str,
        tick: u64,
        record: &mut Record,
        replay: Option<&Replay>,
        server: &PlayerMotion,
    ) -> (Vec<window::Op>, Sync) {
        let ring = self
            .rings
            .entry(conn)
            .or_insert_with(|| Ring::new(uuid, name, dim));
        ring.entity_id = entity_id;
        let log = record.take_log_into(std::mem::take(&mut self.spare.ops));
        let lost = log
            .as_ref()
            .is_none_or(|ops| ops.iter().any(|op| matches!(op, window::Op::Lost)));
        let moved = ring.enter(dim, self.seq);
        ring.pending = false;
        // The replay the last turn left is gone (a respawn gives the new player a new one, in the
        // same level too): no record's call says so, and turns can't be played across it either.
        let dropped = ring.replayed && replay.is_none();
        let mut sync = std::mem::take(&mut self.spare.sync);
        sync.read(server, &mut self.spare.attributes);
        let keyframe = lost || moved || dropped || ring.wants_keyframe(tick);
        if keyframe {
            let keyframe = Keyframe::of(self.seq, tick, replay, record, server);
            ring.keyframe(keyframe, lost || moved || dropped);
        }
        // A step has the attributes only where they changed, or after a keyframe.
        if keyframe || self.spare.attributes.0 != ring.attributes {
            ring.attributes.clone_from(&self.spare.attributes.0);
            sync.attributes = Some(ring.attributes.clone());
        }
        (log.unwrap_or_default(), sync)
    }

    /// After a turn: the turn kept with the `ways` its body went in each run (a turn of several
    /// ticks, a restart at a teleport, each guess) and the boxes their collisions looked through
    /// (`reads`), the ring trimmed, and a sample of clean play drawn once a player-minute.
    fn after_turn(
        &mut self,
        conn: u32,
        uuid: u128,
        tick: u64,
        step: &Step,
        ways: &[Way],
        reads: &[Aabb],
        supports: &[[i32; 3]],
    ) {
        self.spare.bytes.0.clear();
        window::put_step(&mut self.spare.bytes, step);
        let at = [
            step.turn.position,
            step.played.last().map_or(step.turn.position, |p| p.at),
        ];
        let Some(ring) = self.rings.get_mut(&conn) else {
            return;
        };
        let mut last = [i32::MIN; 3];
        let mut first = 0;
        for &(way, end) in ways {
            ring.way(self.seq, tick, way, &mut last);
            let ends = way.map(|p| margin(p.map(|v| v.floor() as i32)));
            for &read in reads.get(first..end).unwrap_or_default() {
                ring.read(self.seq, tick, read, &ends);
            }
            first = end;
        }
        for &cell in supports {
            ring.support(self.seq, tick, cell);
        }
        ring.push(self.seq, tick, at, &self.spare.bytes.0);
        self.seq += 1;
        ring.turns += 1;
        if ring.turns.is_multiple_of(60 * TICKS)
            && sample(uuid, ring.turns / (60 * TICKS)) < self.config.sample_rate
        {
            ring.trigger("sample", tick, &self.config, None);
        }
        self.bound(conn, tick);
    }

    /// Player `conn`'s ring back within [`RING_BYTES`] after something was added at `tick`.
    fn bound(&mut self, conn: u32, tick: u64) {
        let before = u64::from(self.config.before_seconds) * TICKS;
        if let Some(ring) = self.rings.get_mut(&conn) {
            let keep = ring.needs(tick.saturating_sub(before));
            ring.trim(keep, RING_BYTES);
        }
    }

    /// What the game's excuse rules read for guest `conn`'s last turn.
    pub fn excuse<K: AsRef<str>>(&mut self, conn: u32, tick: u64, excuse: &Excuse<K>) {
        if self.broken {
            return;
        }
        // Only after this tick's turn: one the recorder didn't keep has no excuse either.
        if let Some(ring) = self.rings.get_mut(&conn)
            && ring
                .segments
                .back()
                .and_then(|s| s.turns.last())
                .is_some_and(|t| t.1 == tick)
        {
            self.spare.bytes.0.clear();
            window::put_excuse(&mut self.spare.bytes, excuse);
            ring.push_excuse(&self.spare.bytes.0);
            self.bound(conn, tick);
        }
    }

    /// Records a server-timed PvP / crystal combat event on `conn`'s rolling ring.
    pub fn combat_event(
        &mut self,
        conn: u32,
        tick: u64,
        kind: CombatEventKind,
        focus_block: Option<[i32; 3]>,
        other_participant: Option<Participant>,
    ) {
        if self.broken {
            return;
        }
        let seq = self.seq;
        let Some(ring) = self.rings.get_mut(&conn) else {
            return;
        };
        if ring.segments.is_empty() {
            return;
        }
        let pvp = match &kind {
            CombatEventKind::CrystalPlace { .. } | CombatEventKind::CrystalDetonate { .. } => true,
            CombatEventKind::Damage { .. } => other_participant.is_some(),
            _ => false,
        };
        let ev = CombatEvent { seq, tick, kind };
        self.spare.bytes.0.clear();
        window::put_combat_event(&mut self.spare.bytes, &ev);
        ring.push_combat(seq, &self.spare.bytes.0);
        ring.last_combat_tick = Some(tick);
        if pvp {
            ring.last_pvp_tick = Some(tick);
        }
        if let Some(cell) = focus_block {
            ring.combat_point(seq, tick, cell);
        }
        if let Some(p) = other_participant {
            ring.note_combatant(tick, p);
        }
        self.seq += 1;
        self.bound(conn, tick);
    }

    /// Notes that `other` was recently involved in combat with `conn` without writing an event.
    pub fn note_combatant(&mut self, conn: u32, tick: u64, other: Participant) {
        if self.broken {
            return;
        }
        if let Some(ring) = self.rings.get_mut(&conn) {
            ring.note_combatant(tick, other);
        }
    }

    /// `conn` hit another player: what a death soon after is put down to.
    pub fn note_hit(&mut self, conn: u32, tick: u64, victim: Participant) {
        if let Some(ring) = self.rings.get_mut(&conn) {
            ring.last_pvp_tick = Some(tick);
        }
        self.note_combatant(conn, tick, victim);
    }

    /// Records a deduplicated health / absorption change on `conn`'s rolling ring.
    pub fn vitals(&mut self, conn: u32, tick: u64, health: f32, absorption: f32) {
        if self.broken {
            return;
        }
        let Some(ring) = self.rings.get_mut(&conn) else {
            return;
        };
        match ring.last_vitals {
            None => {
                ring.last_vitals = Some((health, absorption));
            }
            Some((oh, oa)) if (oh - health).abs() > 1e-4 || (oa - absorption).abs() > 1e-4 => {
                ring.last_vitals = Some((health, absorption));
                if ring.segments.is_empty() {
                    return;
                }
                let seq = self.seq;
                let ev = CombatEvent {
                    seq,
                    tick,
                    kind: CombatEventKind::HealthChange {
                        old_health: oh,
                        new_health: health,
                        old_absorption: oa,
                        new_absorption: absorption,
                    },
                };
                self.spare.bytes.0.clear();
                window::put_combat_event(&mut self.spare.bytes, &ev);
                ring.push_combat(seq, &self.spare.bytes.0);
                self.seq += 1;
                self.bound(conn, tick);
            }
            Some(_) => {}
        }
    }

    /// Records deduplicated armor / offhand changes (`[head, chest, legs, feet, offhand]`).
    /// Zero allocations when unchanged.
    pub fn equip(
        &mut self,
        conn: u32,
        tick: u64,
        slots: [Option<(&str, u16)>; 5],
        cause: EquipSwapCause,
    ) {
        if self.broken {
            return;
        }
        let Some(ring) = self.rings.get_mut(&conn) else {
            return;
        };
        let Some(mut prev) = ring.last_equip.take() else {
            ring.last_equip = Some(slots.map(|s| s.map(|(n, c)| (n.to_owned(), c))));
            return;
        };
        let mut any_changed = false;
        for (i, &cur) in slots.iter().enumerate() {
            let same = match (&prev[i], cur) {
                (None, None) => true,
                (Some((pn, pc)), Some((cn, cc))) => pn == cn && *pc == cc,
                _ => false,
            };
            if same {
                continue;
            }
            let (old_item, old_count) = match prev[i].take() {
                Some((n, c)) => (n, c),
                None => (String::new(), 0),
            };
            let (new_item, new_count) = match cur {
                Some((n, c)) => {
                    prev[i] = Some((n.to_owned(), c));
                    (n.to_owned(), c)
                }
                None => (String::new(), 0),
            };
            if !ring.segments.is_empty() {
                let seq = self.seq;
                let ev = CombatEvent {
                    seq,
                    tick,
                    kind: CombatEventKind::EquipSwap {
                        slot: i as u8,
                        old_item,
                        old_count,
                        new_item,
                        new_count,
                        cause,
                    },
                };
                self.spare.bytes.0.clear();
                window::put_combat_event(&mut self.spare.bytes, &ev);
                ring.push_combat(seq, &self.spare.bytes.0);
                self.seq += 1;
                any_changed = true;
            }
        }
        ring.last_equip = Some(prev);
        if any_changed {
            self.bound(conn, tick);
        }
    }

    /// Whether `conn`'s ring is due for a nearby-combatants snapshot at `tick`
    /// (20 Hz during active combat, 5 Hz otherwise when nearby players/crystals exist).
    pub fn wants_combatants(&self, conn: u32, tick: u64) -> bool {
        if self.broken {
            return false;
        }
        let Some(ring) = self.rings.get(&conn) else {
            return false;
        };
        if ring.segments.is_empty() {
            return false;
        }
        let high_hz = ring
            .last_combat_tick
            .is_some_and(|t| tick.saturating_sub(t) <= COMBAT_HIGH_HZ_TICKS);
        if high_hz {
            return true;
        }
        ring.last_combatants_tick
            .is_none_or(|t| tick.saturating_sub(t) >= 4)
    }

    /// An idle scan found nobody near `conn`: the next one is due as after a snapshot.
    pub fn scanned_combatants(&mut self, conn: u32, tick: u64) {
        if let Some(ring) = self.rings.get_mut(&conn) {
            ring.last_combatants_tick = Some(tick);
        }
    }

    /// Records a nearby combatants + end crystals snapshot on `conn`'s rolling ring.
    pub fn combatants(
        &mut self,
        conn: u32,
        tick: u64,
        players: Vec<CombatantState>,
        crystals: Vec<CrystalState>,
    ) {
        if self.broken || (players.is_empty() && crystals.is_empty()) {
            return;
        }
        if !self.wants_combatants(conn, tick) {
            return;
        }
        let seq = self.seq;
        let Some(ring) = self.rings.get_mut(&conn) else {
            return;
        };
        let snap = CombatantsSnapshot {
            seq,
            tick,
            players,
            crystals,
        };
        self.spare.bytes.0.clear();
        window::put_combatants(&mut self.spare.bytes, &snap);
        ring.push_combat(seq, &self.spare.bytes.0);
        ring.last_combatants_tick = Some(tick);
        self.seq += 1;
        self.bound(conn, tick);
    }

    /// Whether `conn` has recent PvP or crystal combat activity within [`COMBAT_RECENT_TICKS`].
    pub fn has_recent_pvp(&self, conn: u32, tick: u64) -> bool {
        if self.broken {
            return false;
        }
        let Some(ring) = self.rings.get(&conn) else {
            return false;
        };
        let cutoff = tick.saturating_sub(COMBAT_RECENT_TICKS);
        ring.last_pvp_tick.is_some_and(|t| t >= cutoff)
    }

    /// Records a PvP/crystal death and persists overlapping windows for victim + involved players.
    pub fn pvp_death(&mut self, death: PvpDeath<'_>) {
        let PvpDeath {
            victim_conn,
            tick,
            pos,
            killer_uuid,
            killer_entity,
            damage_type,
            nearby_conns,
        } = death;
        if self.broken {
            return;
        }
        self.combat_event(
            victim_conn,
            tick,
            CombatEventKind::PvpDeath {
                pos,
                killer_uuid,
                killer_entity,
                damage_type: damage_type.to_owned(),
            },
            Some(pos.map(|v| v.floor() as i32)),
            None,
        );
        // `alerts_only` windows open on alerts alone.
        if !self.config.record_pvp_deaths || self.config.alerts_only {
            return;
        }
        let cutoff = tick.saturating_sub(COMBAT_RECENT_TICKS);
        let (victim_dim, recent_uuids): (String, Vec<u128>) = match self.rings.get(&victim_conn) {
            Some(ring) => (
                ring.dim.clone(),
                ring.recent_combatants
                    .iter()
                    .filter(|(t, _)| *t >= cutoff)
                    .map(|(_, p)| p.uuid)
                    .collect(),
            ),
            None => return,
        };
        let mut involved: Vec<u32> = vec![victim_conn];
        // The killer keeps a place however many others there are.
        involved.extend(self.rings.iter().find_map(|(&c, ring)| {
            (c != victim_conn && ring.dim == victim_dim && killer_uuid == Some(ring.uuid))
                .then_some(c)
        }));
        for (&c, ring) in &self.rings {
            if involved.len() >= MAX_PARTICIPANTS {
                break;
            }
            if involved.contains(&c) || ring.dim != victim_dim {
                continue;
            }
            if recent_uuids.contains(&ring.uuid) || nearby_conns.contains(&c) {
                involved.push(c);
            }
        }
        let fight_id = self.join_fights(&involved);
        let mut participants: Vec<Participant> = Vec::new();
        for &c in &involved {
            if let Some(ring) = self.rings.get(&c) {
                merge_participants(
                    &mut participants,
                    &[Participant {
                        uuid: ring.uuid,
                        name: ring.name.clone(),
                        entity_id: ring.entity_id,
                    }],
                );
            }
        }
        for c in involved {
            if let Some(ring) = self.rings.get_mut(&c)
                && ring.may_open(&self.incidents)
            {
                ring.trigger_with(
                    "pvp_death",
                    tick,
                    &self.config,
                    None,
                    Some(fight_id),
                    &participants,
                );
            }
            self.bound(c, tick);
        }
    }

    /// One fight id for `conns`: open windows under another id join it, so that an
    /// incident which links two fights still groups all their files.
    fn join_fights(&mut self, conns: &[u32]) -> u64 {
        let ids: Vec<u64> = conns
            .iter()
            .filter_map(|c| self.rings.get(c)?.open.as_ref()?.fight_id)
            .collect();
        let Some(&id) = ids.first() else {
            return next_fight_id();
        };
        for ring in self.rings.values_mut() {
            if let Some(open) = ring.open.as_mut()
                && open.fight_id.is_some_and(|other| ids.contains(&other))
            {
                open.fight_id = Some(id);
            }
        }
        id
    }

    /// The anticheat flagged guest `conn` (`Hub::flag_to`): a window opens, or the open one goes on.
    pub fn flag(
        &mut self,
        conn: u32,
        check: &str,
        weight: f32,
        vl: f32,
        setback: bool,
        kick: bool,
        tick: u64,
        alert: bool,
    ) {
        if self.broken {
            return;
        }
        let cutoff = tick.saturating_sub(COMBAT_RECENT_TICKS);
        let (should_fanout, co_uuids, primary_participants, existing_fight_id) = {
            let Some(ring) = self.rings.get_mut(&conn) else {
                return;
            };
            // One new alert window per player-minute. Kicks always qualify.
            if self.config.alerts_only
                && ring.open.is_none()
                && !kick
                && (!alert || !ring.may_open(&self.incidents))
            {
                return;
            }
            let recent: Vec<u128> = ring
                .recent_combatants
                .iter()
                .filter(|(t, _)| *t >= cutoff)
                .map(|(_, p)| p.uuid)
                .collect();
            let fanout = !recent.is_empty();
            let participants = if fanout {
                ring.recent_participants(tick)
            } else {
                Vec::new()
            };
            let fid = ring.open.as_ref().and_then(|o| o.fight_id);
            (fanout, recent, participants, fid)
        };
        let mut co_conns: Vec<u32> = Vec::new();
        let mut fight_id = existing_fight_id;
        if should_fanout {
            let dim = self.rings.get(&conn).map(|r| r.dim.clone());
            for (&c, ring) in &self.rings {
                if c != conn && co_uuids.contains(&ring.uuid) && dim.as_ref() == Some(&ring.dim) {
                    co_conns.push(c);
                }
            }
            if !co_conns.is_empty() {
                let mut joined = vec![conn];
                joined.extend_from_slice(&co_conns);
                fight_id = Some(self.join_fights(&joined));
            }
        }
        let flag = Flag {
            tick,
            check: check.to_owned(),
            weight,
            vl,
            setback,
            kick,
        };
        if let Some(ring) = self.rings.get_mut(&conn) {
            if !ring.trigger_with(
                check,
                tick,
                &self.config,
                Some(flag),
                fight_id,
                &primary_participants,
            ) {
                if self.flags_cut == 0 {
                    log::warn!("anticheat recorder: a window has more flags than it keeps");
                }
                self.flags_cut += 1;
            }
            self.bound(conn, tick);
        }
        if let Some(fid) = fight_id {
            for c in co_conns {
                let limited = self.config.alerts_only;
                if let Some(ring) = self.rings.get_mut(&c)
                    && (!limited
                        || ring.open.is_some()
                        || ((alert || kick) && ring.may_open(&self.incidents)))
                {
                    ring.trigger_with(
                        "pvp_flag",
                        tick,
                        &self.config,
                        None,
                        Some(fid),
                        &primary_participants,
                    );
                }
                self.bound(c, tick);
            }
        }
    }

    /// The blocks the level `dim` wrote since the last call (the world's `recorder_writes`, which
    /// this turns on), with their old states, and the chunks it put in whole. All are kept, not
    /// only those near a path so far: a window's box is the whole path's, made at its end.
    pub fn heard_blocks(&mut self, dim: &str, world: &mut crate::world::World) {
        self.heard_blocks_until(dim, world, None);
    }

    /// [`Recorder::heard_blocks`] in a stop, which hears no more past `deadline`: the level's
    /// writes are then lost, and its windows incomplete.
    pub fn heard_blocks_until(
        &mut self,
        dim: &str,
        world: &mut crate::world::World,
        deadline: Option<Instant>,
    ) {
        if self.broken {
            return;
        }
        self.start_writer();
        let d = self.dim(dim);
        let (Some(list), Some(loads)) = (
            world.recorder_writes.as_mut(),
            world.chunks.recorder_loads.as_mut(),
        ) else {
            world.recorder_writes.get_or_insert_default();
            world.chunks.recorder_loads.get_or_insert_default();
            // What came before the lists were on is unknown.
            self.writes_lost[usize::from(d)] = self.seq;
            return;
        };
        if list.len() >= crate::world::RECORDER_WRITES_KEPT
            || loads.len() >= crate::world::RECORDER_WRITES_KEPT
        {
            self.writes_lost[usize::from(d)] = self.seq;
        }
        // In the order they came: a write before its chunk was put in whole went with it.
        let mut loads = loads.drain(..).peekable();
        // Writes and chunks alike count toward a batch.
        let mut heard = 0usize;
        let mut late = || {
            heard += 1;
            heard % BATCH == 1 && past(deadline)
        };
        for ((x, y, z), old, new, order) in list.drain(..) {
            if late() {
                self.writes_lost[usize::from(d)] = self.seq;
                return;
            }
            while let Some(((cx, cz), _)) = loads.next_if(|l| l.1 < order) {
                if late() {
                    self.writes_lost[usize::from(d)] = self.seq;
                    return;
                }
                self.lost.insert((d, cx, cz), self.seq);
            }
            if self.writes.len() == WRITES_KEPT
                && let Some(w) = self.writes.pop_front()
            {
                let l = &mut self.writes_lost[usize::from(w.dim)];
                *l = (*l).max(w.seq + 1);
            }
            self.writes.push_back(BlockWrite {
                seq: self.seq,
                dim: d,
                at: [x, y, z],
                old,
                new,
            });
            self.seq += 1;
        }
        for ((x, z), _) in loads {
            if late() {
                self.writes_lost[usize::from(d)] = self.seq;
                return;
            }
            self.lost.insert((d, x, z), self.seq);
        }
        if self.lost.len() > LOADS_KEPT {
            self.lost.clear();
            let seq = self.seq;
            self.writes_lost.iter_mut().for_each(|l| *l = seq);
        }
    }

    /// Drops the writes and loads older than every ring's first keyframe: no window reaches them.
    /// The load markers, a map scanned whole, go once a second at most (`tick`).
    fn forget(&mut self, tick: u64) {
        let oldest = self
            .rings
            .values()
            .filter_map(|r| r.segments.front())
            .map(|s| s.keyframe.seq)
            .min()
            .unwrap_or(self.seq);
        while self.writes.front().is_some_and(|w| w.seq < oldest) {
            self.writes.pop_front();
        }
        if tick.abs_diff(self.pruned) >= TICKS {
            self.lost.retain(|_, at| *at >= oldest);
            self.incidents
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .sweep();
            self.pruned = tick;
        }
    }

    /// The end of a server tick: a window due (its time is up, its player left, or left the level
    /// it was in) is made with the blocks of its level among `levels` (`name`: a state's name),
    /// and handed to the writer. `live` says which players are still on.
    pub fn tick_end(
        &mut self,
        tick: u64,
        levels: &[Level],
        live: impl Fn(u32) -> bool,
        name: impl Fn(u32) -> Option<BlockName>,
    ) {
        if self.broken {
            return;
        }
        let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.finish_due(tick, levels, &live, &name, None);
        }));
        if done.is_err() {
            self.fail("a window could not be made");
        }
    }

    /// The server stops: every window still to be made is made, in whichever of `levels` it was
    /// recorded, as if its player had left. All of the stop from `began` (the levels' last blocks
    /// heard first), making the windows and the writer's writing them, takes `wait` at most; what
    /// isn't done by then is lost rather than the stop held up.
    pub fn stop(
        &mut self,
        tick: u64,
        levels: &[Level],
        name: impl Fn(u32) -> Option<BlockName>,
        began: Instant,
        wait: Duration,
    ) {
        let deadline = began + wait;
        if !self.broken {
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                self.finish_due(tick, levels, &|_| false, &name, Some(deadline));
            }));
            if done.is_err() {
                self.fail("a window could not be made");
            }
        }
        self.finish(deadline.saturating_duration_since(Instant::now()));
        log::info!("anticheat recorder: stopped in {:?}", began.elapsed());
    }

    fn finish_due(
        &mut self,
        tick: u64,
        levels: &[Level],
        live: &dyn Fn(u32) -> bool,
        name: &dyn Fn(u32) -> Option<BlockName>,
        stopping: Option<Instant>,
    ) {
        let mut due: Vec<(u64, u32, bool)> = Vec::new();
        for (&conn, ring) in &self.rings {
            due.extend(ring.sealed.iter().map(|(_, open)| (open.until, conn, true)));
            if let Some(open) = &ring.open
                && (open.until <= tick || !live(conn))
            {
                due.push((open.until, conn, false));
            }
        }
        // One window a tick over all the levels, the longest due first: each costs the game
        // thread up to a few milliseconds, and players who flagged together (joined together, a
        // lag spike) fall due together. A player who left keeps its ring until its windows are
        // made; a stop makes them all, as long as its time lasts.
        due.sort_unstable();
        if stopping.is_none() {
            due.truncate(usize::from(self.made != Some(tick)));
        }
        for (_, conn, sealed) in due {
            let Some(ring) = self.rings.get_mut(&conn) else {
                continue;
            };
            let taken = if sealed {
                (!ring.sealed.is_empty()).then(|| ring.sealed.remove(0))
            } else {
                ring.open.take().map(|open| (ring.dim.clone(), open))
            };
            let Some((dim, open)) = taken else {
                continue;
            };
            ring.made(&open);
            self.unmade += std::mem::take(&mut ring.dropped);
            let Some(level) = levels.iter().find(|l| l.dim == dim) else {
                self.unmade += 1;
                continue;
            };
            if past(stopping) {
                self.unmade += 1;
                continue;
            }
            self.made = Some(tick);
            let d = self.dim(&dim);
            let window = self.window(conn, d, level, &open, name, stopping);
            // However far it got: past the deadline nothing more is handed on.
            if past(stopping) {
                self.unmade += 1;
            } else if let Some(window) = window {
                self.send(window, stopping);
            }
        }
        // A stop clears it all next.
        if stopping.is_some() {
            return;
        }
        self.rings
            .retain(|conn, ring| ring.open.is_some() || !ring.sealed.is_empty() || live(*conn));
        self.forget(tick);
    }

    /// The window `open` of guest `conn`, its blocks taken from `level` (`d`) as it is now and put
    /// back as they were at its start; None past `deadline`.
    fn window(
        &self,
        conn: u32,
        d: u16,
        level: &Level,
        open: &Open,
        name: &dyn Fn(u32) -> Option<BlockName>,
        deadline: Option<Instant>,
    ) -> Option<Window> {
        let world = level.world;
        let block = |[x, y, z]: [i32; 3]| (world.block(x, y, z).0, world.loaded(x, z));
        let ring = self.rings.get(&conn)?;
        let Taken {
            mut keyframe,
            data: mut steps,
            path,
            mut last,
            mut gap,
            supports,
            combat_points,
        } = ring.take(open)?;
        // The boxes' union as ranges of y a column: a few hash lookups a cell of the path rather
        // than one a block, as this runs on the game thread. Latest first: a path longer than
        // BOX_BLOCKS keeps its end, where the trigger is.
        let mut columns: FxHashMap<[i32; 2], Vec<[i32; 2]>> = FxHashMap::default();
        let mut cells: FxHashSet<[i32; 3]> = FxHashSet::default();
        // Each chunk the boxes reach, with the first turn whose box did.
        let mut reached: FxHashMap<(i32, i32), u64> = FxHashMap::default();
        let mut blocks = 0;
        let mut cut = None;
        'path: for (k, &(seq, tick, p)) in path.iter().rev().enumerate() {
            if k % BATCH == 0 && past(deadline) {
                return None;
            }
            let c = p.map(|v| v.floor() as i32);
            for cx in (c[0] - ACROSS) >> 4..=(c[0] + ACROSS) >> 4 {
                for cz in (c[2] - ACROSS) >> 4..=(c[2] + ACROSS) >> 4 {
                    reached.insert((cx, cz), seq);
                }
            }
            if !cells.insert(c) {
                continue;
            }
            for x in c[0] - ACROSS..=c[0] + ACROSS {
                for z in c[2] - ACROSS..=c[2] + ACROSS {
                    if blocks + (BELOW + ABOVE + 1) as usize > BOX_BLOCKS {
                        cut = Some(tick);
                        break 'path;
                    }
                    let ys = columns.entry([x, z]).or_default();
                    blocks += merge(ys, [c[1] - BELOW, c[1] + ABOVE]);
                }
            }
        }
        // A support a body kept from elsewhere: its block alone (whether its chunk is loaded
        // steers a client's fall), not a box around it.
        for &(seq, tick, [x, y, z]) in supports.iter().rev() {
            if cut.is_some_and(|c| tick < c) {
                break;
            }
            if blocks + 1 > BOX_BLOCKS {
                cut = Some(cut.map_or(tick, |c| c.max(tick)));
                break;
            }
            reached
                .entry((x >> 4, z >> 4))
                .and_modify(|s| *s = (*s).min(seq))
                .or_insert(seq);
            blocks += merge(columns.entry([x, z]).or_default(), [y, y]);
        }
        // Combat focus blocks (crystal placement/detonation, PvP attacks): include a wider box
        // around each focus point for obsidian/anchor/blast-occlusion reconstruction.
        let mut combat_cells: FxHashSet<[i32; 3]> = FxHashSet::default();
        let mut combat_cut = false;
        'combat: for &(seq, tick, c) in combat_points.iter().rev() {
            if cut.is_some_and(|ct| tick < ct) {
                break;
            }
            if !combat_cells.insert(c) {
                continue;
            }
            for cx in (c[0] - COMBAT_ACROSS) >> 4..=(c[0] + COMBAT_ACROSS) >> 4 {
                for cz in (c[2] - COMBAT_ACROSS) >> 4..=(c[2] + COMBAT_ACROSS) >> 4 {
                    reached
                        .entry((cx, cz))
                        .and_modify(|s| *s = (*s).min(seq))
                        .or_insert(seq);
                }
            }
            for x in c[0] - COMBAT_ACROSS..=c[0] + COMBAT_ACROSS {
                for z in c[2] - COMBAT_ACROSS..=c[2] + COMBAT_ACROSS {
                    if blocks + (COMBAT_BELOW + COMBAT_ABOVE + 1) as usize > BOX_BLOCKS {
                        combat_cut = true;
                        break 'combat;
                    }
                    let ys = columns.entry([x, z]).or_default();
                    blocks += merge(ys, [c[1] - COMBAT_BELOW, c[1] + COMBAT_ABOVE]);
                }
            }
        }
        // Cut short: the window starts at the first keyframe after what didn't fit, if that is
        // still before its trigger; else it keeps its start, its blocks incomplete.
        let mut complete = true;
        if let Some(cut) = cut {
            let later = ring
                .segments
                .iter()
                .map(|s| s.keyframe.tick)
                .find(|&t| t > cut)
                .filter(|&t| t <= open.trigger_tick);
            let retaken = later.and_then(|start| {
                ring.take(&Open {
                    start,
                    ..open.clone()
                })
            });
            match retaken {
                Some(t) => (keyframe, steps, last, gap) = (t.keyframe, t.data, t.last, t.gap),
                None => complete = false,
            }
        }
        complete &= !gap && !combat_cut;
        complete &= self
            .writes_lost
            .get(usize::from(d))
            .is_none_or(|&l| l <= keyframe.seq);
        // A chunk put in whole before the window's turns reach it is as they found it, and what
        // was written there before doesn't count; put in whole after, what they read is lost.
        let replaced = |w: &BlockWrite| {
            self.lost
                .get(&(d, w.at[0] >> 4, w.at[2] >> 4))
                .is_some_and(|&at| w.seq < at)
        };
        complete &= self.lost.is_empty()
            || !reached.iter().any(|(&(cx, cz), &seq)| {
                self.lost
                    .get(&(d, cx, cz))
                    .is_some_and(|&at| at > seq.max(keyframe.seq))
            });
        let mut keys: Vec<[i32; 2]> = columns.keys().copied().collect();
        keys.sort_unstable();
        let (mut low, mut high) = ([i32::MAX; 2], [i32::MIN; 2]);
        for &[x, z] in &keys {
            (low, high) = (
                [low[0].min(x), low[1].min(z)],
                [high[0].max(x), high[1].max(z)],
            );
        }
        // By x, z, then y: what a write's position is looked up in.
        let mut order: Vec<[i32; 3]> = Vec::with_capacity(blocks);
        let mut states: Vec<u32> = Vec::with_capacity(blocks);
        for (k, [x, z]) in keys.into_iter().enumerate() {
            // A column is up to a few hundred blocks.
            if k % 256 == 0 && past(deadline) {
                return None;
            }
            for &[low, high] in &columns[&[x, z]] {
                for y in low..=high {
                    let (state, loaded) = block([x, y, z]);
                    complete &= loaded;
                    order.push([x, z, y]);
                    states.push(state);
                }
            }
        }
        let find = |[x, y, z]: [i32; 3]| order.binary_search(&[x, z, y]).ok();
        // Back to the start: every write since in this level and the box's bounds (which are most
        // of what a full log holds), newest first, undone.
        let from = self.writes.partition_point(|w| w.seq < keyframe.seq);
        let mut kept: Vec<(usize, &BlockWrite)> = Vec::new();
        for (k, w) in self.writes.range(from..).enumerate() {
            if k % BATCH == 0 && past(deadline) {
                return None;
            }
            if w.dim == d
                && (low[0]..=high[0]).contains(&w.at[0])
                && (low[1]..=high[1]).contains(&w.at[2])
                && let Some(i) = find(w.at)
                && !replaced(w)
            {
                kept.push((i, w));
            }
        }
        for (k, &(i, w)) in kept.iter().rev().enumerate() {
            if k % BATCH == 0 && past(deadline) {
                return None;
            }
            states[i] = w.old;
        }
        let mut palette: Vec<BlockName> = Vec::new();
        let mut index: FxHashMap<u32, u32> = FxHashMap::default();
        let mut previous: Option<(u32, u32)> = None;
        let mut entry = |state: u32| -> Option<u32> {
            if let Some((s, i)) = previous
                && s == state
            {
                return Some(i);
            }
            let i = match index.get(&state) {
                Some(&i) => i,
                None => {
                    // A state's name is looked up anew: the slow part.
                    if past(deadline) {
                        return None;
                    }
                    palette.push(name(state)?);
                    let i = (palette.len() - 1) as u32;
                    index.insert(state, i);
                    i
                }
            };
            previous = Some((state, i));
            Some(i)
        };
        let mut start: Vec<([i32; 3], u32)> = Vec::with_capacity(order.len());
        for (k, (&[x, z, y], &state)) in order.iter().zip(&states).enumerate() {
            if k % BATCH == 0 && past(deadline) {
                return None;
            }
            start.push(([x, y, z], entry(state)?));
        }
        let mut changes = Vec::new();
        for (k, &(_, w)) in kept.iter().take_while(|(_, w)| w.seq <= last).enumerate() {
            if k % BATCH == 0 && past(deadline) {
                return None;
            }
            changes.push((w.seq, w.at, entry(w.new)?));
        }
        Some(Window {
            legacy_status: false,
            legacy_launch: false,
            commit: option_env!("HORIZON_COMMIT").unwrap_or("").to_owned(),
            dimension: level.dim.to_owned(),
            config: self.settings.clone(),
            uuid: ring.uuid,
            name: ring.name.clone(),
            trigger: open.trigger.clone(),
            trigger_tick: open.trigger_tick,
            flags: open.flags.clone(),
            fight_id: open.fight_id,
            participants: open.participants.clone(),
            keyframe,
            blocks: Blocks {
                complete,
                palette,
                start,
                changes,
            },
            steps,
        })
    }

    /// Its writer thread, started once: by the first blocks heard, so the old windows are swept
    /// on time before any is written.
    pub(super) fn start_writer(&mut self) {
        if self.writer.is_some() || self.region_writer.is_some() || self.broken {
            return;
        }
        let (send, windows) = std::sync::mpsc::sync_channel::<Window>(QUEUED);
        let (done, written) = std::sync::mpsc::sync_channel::<()>(0);
        let store = Store::new(&self.dir, &self.config);
        let spawned = std::thread::Builder::new()
            .name("anticheat-recorder".into())
            .spawn(move || {
                let _done = done;
                write_loop(store, windows, SWEEP_EVERY);
            });
        if spawned.is_err() {
            self.fail("its writer thread could not start");
            return;
        }
        self.writer = Some(Arc::new(send));
        self.written = Some(written);
    }

    /// To the writer; a full queue drops it, or, given a deadline, is waited on until then. Past
    /// the deadline it isn't handed on, and is counted.
    fn send(&mut self, mut window: Window, until: Option<Instant>) {
        self.start_writer();
        loop {
            let shared = self.region_writer.as_ref().and_then(Weak::upgrade);
            let Some(writer) = self.writer.as_ref().or(shared.as_ref()) else {
                return;
            };
            if past(until) {
                self.unmade += 1;
                return;
            }
            match (writer.try_send(window), until) {
                (Ok(()), _) => self.sent += 1,
                (Err(TrySendError::Full(back)), Some(deadline)) => {
                    window = back;
                    let left = deadline.saturating_duration_since(Instant::now());
                    std::thread::sleep(left.min(Duration::from_millis(5)));
                    continue;
                }
                (Err(TrySendError::Full(_)), None) => {
                    if self.dropped == 0 {
                        log::warn!("anticheat recorder: the writer is behind, windows are dropped");
                    }
                    self.dropped += 1;
                }
                (Err(TrySendError::Disconnected(_)), _) => self.fail("its writer stopped"),
            }
            return;
        }
    }

    /// The server stops: nothing more is recorded, and the writer has up to `wait` to write the
    /// windows it holds; those it hasn't by then are lost rather than the stop held up.
    pub fn finish(&mut self, wait: Duration) {
        // From now: letting go of what it holds counts.
        let until = Instant::now() + wait;
        self.broken = true;
        self.rings.clear();
        self.writes.clear();
        // The writer's loop ends once it has written what the closed queue holds.
        self.writer = None;
        if let Some(written) = self.written.take() {
            if written.recv_timeout(until.saturating_duration_since(Instant::now()))
                == Err(RecvTimeoutError::Timeout)
            {
                log::warn!(
                    "anticheat recorder: the server stopped before its windows were written"
                );
            }
            log::info!(
                "anticheat recorder: {} windows handed to the writer, {} dropped, {} not made, {} flags not kept",
                self.sent,
                self.dropped,
                self.unmade,
                self.flags_cut
            );
        }
    }

    /// The bytes the players' turns hold, keyframes, places and flags included.
    pub fn memory(&self) -> usize {
        self.rings.values().map(Ring::held).sum()
    }

    /// For tests of the game's calls: an empty ring for `conn`.
    #[doc(hidden)]
    pub fn watch(&mut self, conn: u32) {
        self.rings
            .entry(conn)
            .or_insert_with(|| Ring::new(u128::from(conn), "", ""));
    }

    /// For tests of the game's calls: who `conn`'s ring holds as recent combatants.
    #[doc(hidden)]
    pub fn combatants_of(&self, conn: u32) -> Vec<u128> {
        self.rings.get(&conn).map_or_else(Vec::new, |ring| {
            ring.recent_combatants.iter().map(|c| c.1.uuid).collect()
        })
    }
}

impl Drop for Recorder {
    /// A stop that didn't [`Recorder::finish`] (a single-player server's, a recorder turned off).
    fn drop(&mut self) {
        self.finish(STOP_WAIT);
    }
}

/// The last ticks the replay played in a turn, in `out` (emptied first).
fn played(
    replay: Option<&Replay>,
    turned: Turned,
    mut out: Vec<super::prediction::Played>,
) -> Vec<super::prediction::Played> {
    out.clear();
    if let Some(r) = replay {
        let n = usize::try_from(turned.plays).unwrap_or(usize::MAX);
        out.extend(
            r.ticks
                .iter()
                .skip(r.ticks.len().saturating_sub(n))
                .copied(),
        );
    }
    out
}

/// A number in [0, 1) for player `uuid`'s `minute`: the same on every run.
pub fn sample(uuid: u128, minute: u64) -> f64 {
    // SplitMix64.
    let mut z = (uuid as u64) ^ ((uuid >> 64) as u64).rotate_left(17) ^ minute;
    z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    (z >> 11) as f64 / (1u64 << 53) as f64
}

/// Why a window wasn't written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// The disk has less free than `min_free_gb`.
    Disk,
    /// The day's `max_mb_per_day` is spent.
    Quota,
    /// The file couldn't be written.
    Io,
}

/// The folder the writer keeps the windows in, and its limits.
pub struct Store {
    pub dir: PathBuf,
    pub min_free: u64,
    pub per_day: u64,
    pub max_total: u64,
    pub retention: Duration,
    /// The day (since 1970, UTC) counted, and the bytes written on it.
    day: Option<u64>,
    written: u64,
    /// Cached total bytes of `.acw` files in `dir` (`None` until scanned or after sweep).
    total_bytes: Cell<Option<u64>>,
    /// Partial files begun, for their names.
    parts: u64,
}

impl Store {
    pub fn new(dir: &Path, config: &RecorderConfig) -> Self {
        Self {
            dir: dir.to_owned(),
            min_free: (config.min_free_gb * 1e9) as u64,
            per_day: (config.max_mb_per_day * 1e6) as u64,
            max_total: (config.max_total_mb * 1e6) as u64,
            retention: Duration::from_secs(u64::from(config.retention_days) * 86_400),
            day: None,
            written: 0,
            total_bytes: Cell::new(None),
            parts: 0,
        }
    }

    /// `bytes` as the file `name` (`name-1` and so on where a window has it), unless the disk
    /// (`free`: the bytes free there; unknown counts as too few where a reserve is asked) or the
    /// day's quota says no. Past `max_total`, the oldest `.acw` files are then evicted.
    pub fn save(
        &mut self,
        name: &str,
        bytes: &[u8],
        now: SystemTime,
        free: impl Fn(&Path) -> Option<u64>,
    ) -> Result<PathBuf, Refused> {
        std::fs::create_dir_all(&self.dir).map_err(|_| Refused::Io)?;
        let len = bytes.len() as u64;
        if self.max_total > 0 && len > self.max_total {
            return Err(Refused::Quota);
        }
        let room = free(&self.dir).map_or(self.min_free == 0, |f| f >= self.min_free + len);
        if !room {
            return Err(Refused::Disk);
        }
        let day = days(now);
        if self.day != Some(day) {
            // A restart counts what the day's files already hold.
            self.written = self
                .files()
                .filter(|(_, at, _)| days(*at) == day)
                .map(|f| f.2)
                .sum();
            self.day = Some(day);
        }
        if self.written + len > self.per_day {
            return Err(Refused::Quota);
        }
        // Written under a name no other write has, then published under one no window has. A
        // partial file of that name is another write's: a fresh name, and that one left alone.
        let mut created = None;
        for _ in 0..1_000 {
            let part = self
                .dir
                .join(format!("{name}.{}-{}.part", std::process::id(), self.parts));
            self.parts += 1;
            match std::fs::File::options()
                .write(true)
                .create_new(true)
                .open(&part)
            {
                Ok(file) => {
                    created = Some((part, file));
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(_) => return Err(Refused::Io),
            }
        }
        let (part, mut file) = created.ok_or(Refused::Io)?;
        let published = std::io::Write::write_all(&mut file, bytes).and_then(|()| {
            drop(file);
            self.publish(&part, name)
        });
        let _ = std::fs::remove_file(&part);
        let path = published.map_err(|_| Refused::Io)?;
        self.written += len;
        self.evict(&path, len);
        Ok(path)
    }

    /// Deletes the oldest windows until the directory is within `max_total`, `saved` (just
    /// published, `len` bytes) kept: nothing goes before its replacement is on disk.
    fn evict(&self, saved: &Path, len: u64) {
        if self.max_total == 0 {
            return;
        }
        if let Some(total) = self.total_bytes.get()
            && total + len <= self.max_total
        {
            self.total_bytes.set(Some(total + len));
            return;
        }
        let mut files: Vec<_> = self.files().collect();
        files.sort_by_key(|(_, at, _)| *at);
        let mut total: u64 = files.iter().map(|f| f.2).sum();
        for (path, _, size) in files {
            if total <= self.max_total {
                break;
            }
            if path != saved && std::fs::remove_file(&path).is_ok() {
                total = total.saturating_sub(size);
            }
        }
        self.total_bytes.set(Some(total));
    }

    /// `part` linked as `name`, or, where that is taken, as `name` with `-1`, `-2`… before its
    /// extension. A link is the one way to take a name only if no file has it; where it fails
    /// otherwise (a file system without links), nothing is published.
    fn publish(&self, part: &Path, name: &str) -> std::io::Result<PathBuf> {
        let stem = name.strip_suffix(&format!(".{EXTENSION}")).unwrap_or(name);
        for k in 0..1_000 {
            let path = match k {
                0 => self.dir.join(name),
                k => self.dir.join(format!("{stem}-{k}.{EXTENSION}")),
            };
            match std::fs::hard_link(part, &path) {
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                linked => return linked.map(|()| path),
            }
        }
        Err(std::io::ErrorKind::AlreadyExists.into())
    }

    /// The window files there: path, last change, size.
    fn files(&self) -> impl Iterator<Item = (PathBuf, SystemTime, u64)> {
        std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == EXTENSION))
            .filter_map(|e| {
                let meta = e.metadata().ok()?;
                Some((e.path(), meta.modified().ok()?, meta.len()))
            })
    }

    /// Deletes the window files older than the retention, and the partial ones of writes that
    /// never finished; returns how many.
    pub fn sweep(&self, now: SystemTime) -> usize {
        let partial = format!(".{EXTENSION}.");
        let old: Vec<PathBuf> = std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let path = e.path();
                let name = path.file_name()?.to_str()?;
                let keep = if path.extension().is_some_and(|x| x == EXTENSION) {
                    self.retention
                } else if name.contains(&partial) && name.ends_with(".part") {
                    STALE_PART
                } else {
                    return None;
                };
                let at = e.metadata().ok()?.modified().ok()?;
                now.duration_since(at)
                    .is_ok_and(|age| age > keep)
                    .then_some(path)
            })
            .collect();
        let removed = old
            .iter()
            .filter(|p| std::fs::remove_file(p).is_ok())
            .count();
        if removed > 0 {
            self.total_bytes.set(None);
        }
        removed
    }
}

fn days(at: SystemTime) -> u64 {
    at.duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() / 86_400)
}

/// A window's file name: when, whose, why.
pub fn file_name(window: &Window, now: SystemTime) -> String {
    let secs = now
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let clean = |s: &str| -> String {
        s.chars()
            .take(32)
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' {
                    c
                } else {
                    '-'
                }
            })
            .collect()
    };
    format!(
        "{secs}-{}-{}-{}.{EXTENSION}",
        clean(&window.name),
        clean(&window.trigger),
        window.trigger_tick
    )
}

/// Adds `[low, high]` to a column's sorted, disjoint ranges of y; how many blocks that added.
fn merge(ys: &mut Vec<[i32; 2]>, [low, high]: [i32; 2]) -> usize {
    let count = |ys: &[[i32; 2]]| ys.iter().map(|r| (r[1] - r[0] + 1) as usize).sum::<usize>();
    let before = count(ys);
    let first = ys.partition_point(|r| r[1] < low - 1);
    let mut end = first;
    let mut joined = [low, high];
    while end < ys.len() && ys[end][0] <= high + 1 {
        joined = [joined[0].min(ys[end][0]), joined[1].max(ys[end][1])];
        end += 1;
    }
    ys.splice(first..end, [joined]);
    count(ys) - before
}

/// The writer thread: each window to a file, the old ones deleted at its start and `every` after,
/// windows or not. Each kind of refusal is logged once.
fn write_loop(mut store: Store, windows: Receiver<Window>, every: Duration) {
    let mut told = [false; 3];
    let mut swept: Option<Instant> = None;
    loop {
        if swept.is_none_or(|t| t.elapsed() >= every) {
            store.sweep(SystemTime::now());
            swept = Some(Instant::now());
        }
        let due = swept.map_or(Duration::ZERO, |t| every.saturating_sub(t.elapsed()));
        let window = match windows.recv_timeout(due) {
            Ok(window) => window,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        // When it came, not when the wait began: its name and its day's quota.
        let now = SystemTime::now();
        let refused = match window.to_bytes() {
            Ok(bytes) => store
                .save(&file_name(&window, now), &bytes, now, |d| {
                    fs4::available_space(d).ok()
                })
                .err(),
            Err(_) => Some(Refused::Io),
        };
        if let Some(refused) = refused {
            let i = refused as usize;
            if !told[i] {
                told[i] = true;
                log::warn!(
                    "anticheat recorder: a window was not written ({refused:?}) to {}",
                    store.dir.display()
                );
            }
        }
    }
}

#[cfg(test)]
#[path = "recorder_tests.rs"]
mod tests;

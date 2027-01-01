//! The movement prediction's record: each of a player's client ticks as the server heard them, so
//! the server can play the tick again with vanilla's movement code and compare (docs/anticheat.md).
//!
//! A vanilla client ends every tick with ServerboundClientTickEndPacket, after the tick's input
//! (ServerboundPlayerInputPacket, sent when the keys change) and its move (ServerboundMovePlayerPacket,
//! when it moved or turned). Those packets arrive in order, so the packets between two tick ends are one
//! client tick.
//!
//! What the server changes about the player (a push, a teleport, an effect) takes effect on the client
//! when it handles the packet, which is some client ticks after the server sent it. At the end of each of
//! its ticks the server sends a ClientboundPingPacket whose id is that server tick; the client answers
//! with ServerboundPongPacket as soon as it handles it, before its next tick runs. A client tick knows
//! the last server tick it had handled: every change of that server tick or an earlier one was in effect
//! during the client tick, none of a later one.

use super::window::{OPS_KEPT, Op};
use crate::effects::StatusFlags;
use horizon_world::attributes::live::{Identities, LiveAttributes};
use std::collections::VecDeque;

/// Client ticks kept: two seconds at 20 a second.
pub const KEPT: usize = 40;

/// Server changes kept, the oldest dropped first.
const CHANGES_KEPT: usize = 64;

/// Changes near the player kept until every kept tick has seen them.
const NEAR_KEPT: usize = 1024;

/// Pings a client's answers may be behind (five seconds of them) before that counts: its ticks are
/// then taken to have handled every ping but the last [`UNANSWERED`], and the hub flags it.
/// Five times the lag the timer check banks, well past the second of pings the ping ledger expects
/// a slow client to have outstanding, and a third of vanilla's keep-alive timeout (15 seconds).
/// Without it a client that never answers would have seen nothing, and every change near it would
/// excuse its ticks for good.
pub const UNANSWERED: u64 = 100;

/// Something the server sent the player that changes how its client moves. The client applies it when
/// it handles the packet, before its next tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Change {
    /// ClientboundSetEntityMotionPacket for the player itself: its new velocity, as the client
    /// decodes it.
    Velocity([f64; 3]),
    /// ClientboundAddEntityMotionPacket's impulse for the player itself (an
    /// explosion's push), added to the velocity.
    Knockback([f64; 3]),
    /// ClientboundUpdateAttributesPacket for the player itself: the server's attributes as the
    /// packet left them ([`Worn`]), but for the movement speed's sprint modifier, which the
    /// client's sprinting decides: `sprint` is whether the packet had it when it carried the
    /// movement speed (the client takes the modifiers as sent, so a sprint modifier the packet
    /// lacks is gone while the client sprints), None when it didn't (the client keeps its own).
    Attributes { sprint: Option<bool> },
    /// ClientboundSetEntityDataPacket for the player itself with its shared flags: their sprinting
    /// bit, which the client takes as sent (SynchedEntityData.assignValues sets the flag alone, its
    /// speed modifier and wasSprinting stay). A client whose sprint the server cleared this way
    /// starts it again in its next aiStep, which adds the modifier back, and says nothing.
    Sprinting(bool),
    /// The same packet's gliding bit, which the client takes as sent too. A vanilla client never
    /// ends a glide of its own (LocalPlayer leaves it to the server): one that lands glides on
    /// along the ground, without the ground's friction, until the server's flag reaches it.
    Gliding(bool),
    /// ClientboundSetEntityDataPacket for the player itself with its living flags: their using bit,
    /// which starts or stops the client's item use (LocalPlayer.onSyncedDataUpdated), whatever it
    /// sent since. Also ClientboundEntityEventPacket USE_ITEM_COMPLETE (false): the client completes
    /// the use it has by then, a shield raised after the meal the server finished included.
    Using(bool),
    /// ClientboundUpdateMobEffectPacket or ClientboundRemoveMobEffectPacket for the player itself:
    /// the server's effects as they were with it ([`Worn`]). (Their attribute modifiers are the
    /// server's: they reach the client as attributes.)
    Effects,
    /// ClientboundPlayerAbilitiesPacket (a game mode, flight given or taken), or the player's chest
    /// slot (a glider put on or taken off): the replay takes these from the server every tick, so a
    /// tick played before the client had them may be off.
    Abilities,
    /// ClientboundPlayerPositionPacket: a teleport. Nothing for the replay to apply: it parts what
    /// the server sent before it, which the client had when it accepted it, from what it sent
    /// after, which the client takes where the teleport put it ([`Record::teleported`]).
    Teleport,
}

/// What a change left the client with. The server's own copy of the player goes on changing, and
/// the client may be ticks from handling the change: with two of them on the way to it, the
/// server's copy has the later one's where the client still has the earlier one's.
#[derive(Clone)]
pub enum Worn {
    /// [`Change::Attributes`]: the player's attributes when the packet went out.
    Attributes(Box<LiveAttributes<Box<dyn Identities>>>),
    /// [`Change::Effects`]: the flags of the player's effects with it.
    Effects(StatusFlags),
}

impl Worn {
    /// Its place in [`Record::had`].
    fn kind(&self) -> usize {
        usize::from(matches!(self, Self::Effects(_)))
    }
}

impl std::fmt::Debug for Worn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Attributes(_) => "Attributes",
            Self::Effects(_) => "Effects",
        })
    }
}

/// A teleport the client accepted: the replay starts again from it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Restart {
    /// Where it put the player.
    pub at: [f64; 3],
    /// It kept the player's motion (an End gateway's).
    pub kept_motion: bool,
    /// The server's `abilities.flying` at the moment the accept arrived, before any later packet in
    /// the same burst toggled flight; `None` for legacy recordings without this field.
    pub flying: Option<bool>,
    /// Client ticks ended before the client accepted it, and changes the server sent before it sent
    /// the teleport: the ones after are the replay's.
    pub ended: u64,
    pub changed: u64,
}

/// One client tick.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ClientTick {
    /// The keys held (ServerboundPlayerInputPacket's flags: forward, backward, left, right, jump,
    /// shift, sprint), as last sent.
    pub input: u8,
    /// Sprinting, as the player's commands left it (ServerboundPlayerCommandPacket).
    pub sprinting: bool,
    /// The rotation the client last sent.
    pub yaw: f32,
    pub pitch: f32,
    /// Where the tick's move said the player is, if it said: a move with a position.
    pub position: Option<[f64; 3]>,
    /// The tick's move packet's flags (1: on the ground, 2: against a wall), if it sent one.
    pub flags: Option<u8>,
    /// The last server tick whose packets the client had handled (its pong) before this tick ended,
    /// or, when its answers were more than [`UNANSWERED`] pings behind, the one [`UNANSWERED`] ticks
    /// before the last ping.
    pub seen: Option<u64>,
    /// A Riptide launch the tick's packets told of ([`super::launch`]): the trident's spin
    /// strength, and whether the player stood on the ground (the lift).
    pub launch: Option<(f64, bool)>,
    /// The tick's last ServerboundUseItemPacket (true) or RELEASE_USE_ITEM (false), if it had
    /// one: from a release on, the client uses no item until its next use, whatever the server
    /// has it using by the time the tick is played.
    pub used: Option<bool>,
    /// What the server made of the tick's last use ([`Record::judged`]): the slowdown of the item
    /// it started (the speed, and whether it stops a sprint), none where it started none.
    pub slowed: Option<(f32, bool)>,
}

/// The most use packets waiting for the game's judgement ([`Record::judged`]). The game judges
/// each in the server tick that heard it, so only a flood reaches this.
const JUDGING_KEPT: usize = 1024;

/// A player's last client ticks.
#[derive(Clone, Debug, Default)]
pub struct Record {
    /// The tick being heard.
    pub(super) current: ClientTick,
    /// The ended ones, oldest first, at most [`KEPT`].
    pub(super) ticks: VecDeque<ClientTick>,
    /// The last server tick the client answered for.
    pub(super) seen: Option<u64>,
    /// The last server tick whose ping was sent to the client.
    pub(super) pinged: Option<u64>,
    /// Pings sent after the last one the client answered.
    pub(super) unanswered: u64,
    /// Client ticks ended since the record began.
    pub(super) ended: u64,
    /// The ticks ended before the client's last ServerboundUseItemPacket.
    pub(super) used: Option<u64>,
    /// The use packets heard that the game hasn't judged yet: each one's sequence and the ticks
    /// ended before it, oldest first, at most [`JUDGING_KEPT`].
    pub(super) judging: VecDeque<(i32, u64, bool)>,
    /// Where an accepted teleport put the player, until the replay starts again from there.
    pub(super) restart: Option<Restart>,
    /// What the server changed, with the server tick that sent it, oldest first.
    pub(super) changes: VecDeque<(u64, Change)>,
    /// Changes heard since the record began.
    pub(super) changed: u64,
    /// Changes heard before the last teleport sent ([`Change::Teleport`]), until one is accepted.
    pub(super) teleport: Option<u64>,
    /// What the changes carried, each with the changes heard before its own and the server tick
    /// that sent it, oldest first, until every kept tick has seen it.
    pub(super) worn: VecDeque<(u64, u64, Worn)>,
    /// What the client had on before those: its attributes, and its effects.
    pub(super) had: [Option<Worn>; 2],
    /// The blocks the server changed near the player (None: an entity it stopped showing the player
    /// from near it, which counts wherever the player has gone since), with the server tick that sent
    /// each, until every kept tick has seen them.
    pub(super) near: VecDeque<(u64, Option<[i32; 3]>)>,
    /// The server tick of the last of them dropped early ([`NEAR_KEPT`] came after it).
    pub(super) near_dropped: Option<u64>,
    /// The calls that changed it since the anticheat's recorder last took them, while it
    /// takes them.
    pub(super) log: Option<Vec<Op>>,
    /// The backlog credit while no replay plays ([`super::LagCredit`]).
    pub(crate) lag: super::LagCredit,
    /// The server ticks a shulker box's lid near the player moved in lately
    /// ([`crate::lan::lids::Near::span`]), set by the game before each turn.
    pub lids: Option<(u64, u64)>,
    /// The geysers near the player that blew lately ([`crate::lan::geysers::Geysers::near`]), set
    /// the same way.
    pub geysers: Vec<crate::lan::geysers::Run>,
}

impl Record {
    /// Logs a call that changed the record, while the recorder takes them.
    fn note(&mut self, op: impl FnOnce() -> Op) {
        if let Some(log) = &mut self.log {
            if log.len() < OPS_KEPT {
                log.push(op());
            } else if !matches!(log.last(), Some(Op::Lost)) {
                log.push(Op::Lost);
            }
        }
    }

    /// The calls logged since the last take (None: none were), logging on from now.
    pub fn take_log(&mut self) -> Option<Vec<Op>> {
        self.log.replace(Vec::new())
    }

    /// [`Record::take_log`], logging on into `spare` (emptied) rather than a new list.
    pub fn take_log_into(&mut self, mut spare: Vec<Op>) -> Option<Vec<Op>> {
        spare.clear();
        self.log.replace(spare)
    }

    /// No more calls logged.
    pub fn stop_log(&mut self) {
        self.log = None;
    }

    /// The tick's move: its position if it has one, the rotation if it has one, and its flags.
    pub fn moved(&mut self, position: Option<[f64; 3]>, rotation: Option<(f32, f32)>, flags: u8) {
        self.note(|| Op::Moved(position, rotation, flags));
        if position.is_some() {
            self.current.position = position;
        }
        if let Some((yaw, pitch)) = rotation {
            (self.current.yaw, self.current.pitch) = (yaw, pitch);
        }
        self.current.flags = Some(flags);
    }

    /// ServerboundPongPacket for the ping sent at the end of `server_tick`. False for an answer to a
    /// ping that was never sent, or one older than an answer already heard: a vanilla client answers
    /// every ping, once, in order.
    pub fn pong(&mut self, server_tick: u64, sent_up_to: u64) -> bool {
        self.note(|| Op::Pong(server_tick, sent_up_to));
        if server_tick > sent_up_to || self.seen.is_some_and(|seen| server_tick <= seen) {
            return false;
        }
        self.seen = Some(server_tick);
        // The pings sent after the one answered are still waiting.
        let after = self.pinged.map_or(0, |p| p.saturating_sub(server_tick));
        self.unanswered = self.unanswered.min(after);
        true
    }

    /// The ping at the end of server tick `server_tick` went out to the client.
    pub fn pinged(&mut self, server_tick: u64) {
        self.note(|| Op::Pinged(server_tick));
        self.pinged = Some(server_tick);
        self.unanswered += 1;
    }

    /// The pings sent after the last one the client answered.
    pub fn unanswered(&self) -> u64 {
        self.unanswered
    }

    /// The last server tick pinged to the client, if any.
    pub fn last_pinged(&self) -> Option<u64> {
        self.pinged
    }

    /// The pings sent after the last one the client answered, when they are more than [`UNANSWERED`].
    pub fn overdue(&self) -> Option<u64> {
        (self.unanswered > UNANSWERED).then_some(self.unanswered)
    }

    /// ServerboundClientTickEndPacket: the tick ends with these keys held and this sprinting. The
    /// next tick starts with the same keys and rotation, until the client says otherwise.
    pub fn tick_end(&mut self, input: u8, sprinting: bool) -> &ClientTick {
        self.note(|| Op::TickEnd(input, sprinting));
        self.current.input = input;
        self.current.sprinting = sprinting;
        // Pings left unanswered for longer than a slow connection takes count as handled.
        let handled = self
            .overdue()
            .and(self.pinged)
            .and_then(|p| p.checked_sub(UNANSWERED));
        self.current.seen = self.seen.max(handled);
        let next = ClientTick {
            yaw: self.current.yaw,
            pitch: self.current.pitch,
            ..ClientTick::default()
        };
        let ended = std::mem::replace(&mut self.current, next);
        if self.ticks.len() == KEPT {
            self.ticks.pop_front();
        }
        self.ticks.push_back(ended);
        self.ended += 1;
        // What the oldest tick kept had seen, every later one had too.
        if let Some(seen) = self.ticks.front().and_then(|t| t.seen) {
            while self.near.front().is_some_and(|&(sent, _)| sent <= seen) {
                self.near.pop_front();
            }
            while self.worn.front().is_some_and(|worn| worn.1 <= seen) {
                self.drop_worn();
            }
            self.near_dropped = self.near_dropped.filter(|&sent| sent > seen);
        }
        self.ticks.back().expect("just pushed")
    }

    /// The ended ticks, oldest first.
    pub fn ticks(&self) -> impl DoubleEndedIterator<Item = &ClientTick> + ExactSizeIterator {
        self.ticks.iter()
    }

    /// The last server tick the client answered for.
    pub fn seen(&self) -> Option<u64> {
        self.seen
    }

    /// Client ticks ended since the record began.
    pub fn ended(&self) -> u64 {
        self.ended
    }

    /// The recorded tick of an accepted report. A positionless report leaves any earlier
    /// position in this tick intact, so the accepted endpoint must still agree with it.
    pub(in crate::lan) fn report_boundary(
        &self,
        to: [f64; 3],
        has_position: bool,
    ) -> Option<super::MoveBoundary> {
        let matches = self.current.position.map_or(!has_position, |at| at == to);
        (self.current.flags.is_some() && matches)
            .then_some(super::MoveBoundary::Report(self.ended + 1))
    }

    /// ServerboundUseItemPacket `sequence`: a use of an item the server starts for it starts in the
    /// tick being heard, before its move. What it slows, the game says ([`Self::judged`]).
    pub fn used(&mut self, sequence: i32) {
        self.note(|| Op::Used(sequence));
        self.used = Some(self.ended);
        (self.current.used, self.current.slowed) = (Some(true), None);
        self.await_judgement(sequence, false);
    }

    /// ServerboundUseItemOnPacket `sequence`, heard in the tick being heard. It may start a use
    /// (food that plants, a brush), which only the game can tell: the tick is a use's once
    /// [`Self::judged`] says one started.
    pub fn block_used(&mut self, sequence: i32) {
        self.note(|| Op::BlockUsed(sequence));
        self.await_judgement(sequence, true);
    }

    fn await_judgement(&mut self, sequence: i32, on_block: bool) {
        // The new one is left out: the older ones, a meal's start among them, keep their place.
        if self.judging.len() < JUDGING_KEPT {
            self.judging.push_back((sequence, self.ended, on_block));
        }
    }

    /// What the server made of use packet `sequence` once it handled it: the slowdown of the item it
    /// started (the speed, and whether it stops a sprint), none where it started none (refused, or a
    /// use over at once). The tick the use came in moves so from the use on, while it is kept. A
    /// packet on a block that started none leaves its tick as it was.
    pub fn judged(&mut self, sequence: i32, slowed: Option<(f32, bool)>) {
        self.note(|| Op::Judged(sequence, slowed));
        let Some(k) = self.judging.iter().position(|&(s, ..)| s == sequence) else {
            return;
        };
        let Some((_, at, on_block)) = self.judging.remove(k) else {
            return;
        };
        if on_block {
            if slowed.is_none() {
                return;
            }
            self.used = self.used.max(Some(at));
        }
        let first = self.ended - self.ticks.len() as u64;
        let tick = if at == self.ended {
            Some(&mut self.current)
        } else {
            at.checked_sub(first)
                .and_then(|i| self.ticks.get_mut(usize::try_from(i).ok()?))
        };
        if let Some(tick) = tick {
            tick.slowed = slowed;
            if on_block {
                tick.used = Some(true);
            }
        }
    }

    /// The game is done with use packet `sequence`: one it dropped or refused before judging it
    /// started nothing.
    pub fn dismiss(&mut self, sequence: i32) {
        if self.judging.iter().any(|&(s, ..)| s == sequence) {
            self.judged(sequence, None);
        }
    }

    /// Use packets still waiting for the game's judgement.
    pub fn awaiting_judgement(&self) -> usize {
        self.judging.len()
    }

    /// The ticks ended before the client's last ServerboundUseItemPacket.
    pub fn used_at(&self) -> Option<u64> {
        self.used
    }

    /// ServerboundPlayerActionPacket RELEASE_USE_ITEM: the client lets go of the item in the
    /// tick being heard, before its move. Also where the client stops using it another way, its
    /// hand given another item (another slot, the hands swapped).
    pub fn released(&mut self) {
        self.note(|| Op::Released);
        self.current.used = Some(false);
    }

    /// The ticks ended before the tick of the client's last release that is still kept.
    pub fn released_at(&self) -> Option<u64> {
        if self.current.used == Some(false) {
            return Some(self.ended);
        }
        let back = self
            .ticks
            .iter()
            .rev()
            .position(|t| t.used == Some(false))?;
        Some(self.ended - 1 - back as u64)
    }

    /// ServerboundPlayerActionPacket RELEASE_USE_ITEM that lets go of a Riptide trident of
    /// `strength` after a full charge, wet: the tick being heard is a launch's, with the lift off
    /// the ground where the player stood (`lift`).
    ///
    /// The game says so after the hub heard the release, and maybe the end of its tick: the
    /// launch is the tick's that had the release.
    pub fn launched(&mut self, strength: f64, lift: bool) {
        self.note(|| Op::Launched(strength, lift));
        let tick = if self.current.used == Some(false) {
            Some(&mut self.current)
        } else {
            self.ticks.iter_mut().rev().find(|t| t.used == Some(false))
        };
        if let Some(tick) = tick {
            tick.launch = Some((strength, lift));
        }
    }

    /// What the first `changed` changes last told the client of its item use, and the server tick
    /// that sent it. None where the client used or let go of an item after it heard, in the first
    /// `played` ticks.
    pub fn told_use(&self, changed: u64, played: u64) -> Option<(u64, bool)> {
        let later = usize::try_from(self.changed.saturating_sub(changed)).ok()?;
        let told = |&(sent, change): &(u64, Change)| match change {
            Change::Using(using) => Some((sent, using)),
            _ => None,
        };
        let (sent, using) = self.changes.iter().rev().skip(later).find_map(told)?;
        let unplayed = usize::try_from(self.ended.saturating_sub(played)).ok()?;
        let acted = (self.ticks.iter().rev().skip(unplayed)).find(|t| t.used.is_some());
        acted
            .is_none_or(|t| t.seen.is_none_or(|seen| seen < sent))
            .then_some((sent, using))
    }

    /// Whether the client, by its last tick, had heard that the use it last sent is over, and has
    /// not clicked since. Not for a use whose tick is no longer kept.
    pub fn use_ended(&self) -> bool {
        self.current.used.is_none()
            && self.ticks.iter().any(|t| t.used.is_some())
            && (self.told_use(self.changes_seen(), self.ended)).is_some_and(|(_, using)| !using)
    }

    /// Whether the tick that came after the first `played` ended before the client last used an
    /// item: what the server started for that use didn't slow it.
    pub fn before_use(&self, played: u64) -> bool {
        self.used.is_some_and(|at| played < at)
    }

    /// The ticks ended after the first `played`, oldest first; None when some of them are no longer
    /// kept.
    pub fn since(&self, played: u64) -> Option<impl Iterator<Item = &ClientTick>> {
        let new = self.ended.checked_sub(played)?;
        let new = usize::try_from(new)
            .ok()
            .filter(|&n| n <= self.ticks.len())?;
        Some(self.ticks.iter().skip(self.ticks.len() - new))
    }

    /// `change`, sent during server tick `server_tick` (before that tick's ping). A
    /// [`Change::Teleport`] is kept as its place among the others, not as one of them.
    pub fn changed(&mut self, server_tick: u64, change: Change) {
        self.note(|| Op::Changed(server_tick, change));
        if change == Change::Teleport {
            self.teleport = Some(self.changed);
            return;
        }
        if self.changes.len() == CHANGES_KEPT {
            self.changes.pop_front();
        }
        self.changes.push_back((server_tick, change));
        self.changed += 1;
    }

    /// What the change last heard carried.
    pub fn wore(&mut self, worn: Worn) {
        self.note(|| Op::Wore(worn.clone()));
        let (Some(change), Some(&(sent, _))) = (self.changed.checked_sub(1), self.changes.back())
        else {
            return;
        };
        // No more of them than changes.
        if self.worn.len() == CHANGES_KEPT {
            self.drop_worn();
        }
        self.worn.push_back((change, sent, worn));
    }

    /// The oldest of what the changes carried is what the client had before the rest.
    fn drop_worn(&mut self) {
        if let Some((_, _, old)) = self.worn.pop_front() {
            let kind = old.kind();
            self.had[kind] = Some(old);
        }
    }

    /// Whether what the client had on before the changes kept is known, of both kinds.
    pub fn started(&self) -> bool {
        self.had.iter().all(Option::is_some)
    }

    /// What the client has on with no change on its way to it, where that isn't known yet: the
    /// server's own.
    pub fn start(&mut self, worn: Worn) {
        self.note(|| Op::Start(worn.clone()));
        let kind = worn.kind();
        self.had[kind].get_or_insert(worn);
    }

    /// What `change`, heard after `before` others, carried, where that is known. One no longer
    /// kept: the last of its kind that isn't, which every kept tick had seen.
    pub fn worn(&self, before: u64, change: Change) -> Option<&Worn> {
        let kind = match change {
            Change::Attributes { .. } => 0,
            Change::Effects => 1,
            _ => return None,
        };
        match self.worn.binary_search_by_key(&before, |worn| worn.0) {
            Ok(found) => Some(&self.worn[found].2),
            Err(0) => self.had[kind].as_ref(),
            Err(_) => None,
        }
    }

    /// What a client that had handled the first `changed` changes still had on, where a later
    /// change is to give it something else: of each kind a later one carried, what the last one
    /// before them did, where that is known.
    pub fn worn_at(&self, changed: u64) -> impl Iterator<Item = &Worn> {
        let later = self.worn.partition_point(|worn| worn.0 < changed);
        (0..2).filter_map(move |kind| {
            let of_kind = |worn: &&(u64, u64, Worn)| worn.2.kind() == kind;
            self.worn.range(later..).find(of_kind)?;
            let last = self.worn.range(..later).rev().find(of_kind);
            last.map(|worn| &worn.2).or(self.had[kind].as_ref())
        })
    }

    /// The client makes its player anew (a respawn after a death): it has nothing on of what the
    /// changes so far carried.
    pub fn made_anew(&mut self) {
        self.note(|| Op::MadeAnew);
        self.worn.clear();
        self.had = [None, None];
    }

    /// Changes heard since the record began.
    pub fn changes(&self) -> u64 {
        self.changed
    }

    /// The changes the client had handled when its last tick ended: what the server sent after the
    /// server tick that tick had seen reaches it later.
    pub fn changes_seen(&self) -> u64 {
        let seen = self.ticks.back().map_or(self.seen, |tick| tick.seen);
        let later = self
            .changes
            .iter()
            .rev()
            .take_while(|&&(sent, _)| seen.is_none_or(|seen| sent > seen))
            .count();
        self.changed - later as u64
    }

    /// The changes after the first `applied`, oldest first; None when some of them are no longer kept.
    pub fn changes_since(
        &self,
        applied: u64,
    ) -> Option<impl Iterator<Item = &(u64, Change)> + Clone> {
        let new = self.changed.checked_sub(applied)?;
        let new = usize::try_from(new)
            .ok()
            .filter(|&n| n <= self.changes.len())?;
        Some(self.changes.iter().skip(self.changes.len() - new))
    }

    /// During server tick `server_tick` (before that tick's ping) the server sent the client the block
    /// at `pos`.
    pub fn changed_near(&mut self, server_tick: u64, pos: [i32; 3]) {
        self.note(|| Op::ChangedNear(server_tick, pos));
        self.note_near(server_tick, Some(pos));
    }

    /// During server tick `server_tick` the server stopped showing the client an entity near it (a
    /// firework it flew with, a mob that pushed it): the client may still have it, wherever it goes.
    pub fn entity_gone(&mut self, server_tick: u64) {
        self.note(|| Op::EntityGone(server_tick));
        if self.near.back() != Some(&(server_tick, None)) {
            self.note_near(server_tick, None);
        }
    }

    fn note_near(&mut self, server_tick: u64, pos: Option<[i32; 3]>) {
        if self.near.len() == NEAR_KEPT {
            self.near_dropped = self.near.pop_front().map(|(sent, _)| sent);
        }
        self.near.push_back((server_tick, pos));
    }

    /// Whether a client tick that had `seen` up to that server tick (its [`ClientTick::seen`]) may
    /// not have had a change at a position for which `near` holds: it still had the old block, or the
    /// entity, where the server no longer has it.
    pub fn unseen_near(&self, seen: Option<u64>, near: impl Fn([i32; 3]) -> bool) -> bool {
        let unseen = |sent: u64| seen.is_none_or(|seen| sent > seen);
        self.near_dropped.is_some_and(unseen)
            || self
                .near
                .iter()
                .any(|&(sent, pos)| unseen(sent) && pos.is_none_or(&near))
    }

    /// The client accepted a teleport to `at` (ServerboundAcceptTeleportationPacket): it goes on from
    /// there, standing still unless the teleport `kept_motion` (an End gateway's). The ticks it ended
    /// before stay, for a replay that hasn't played them yet; the one under way starts again.
    pub fn teleported(&mut self, at: [f64; 3], kept_motion: bool) {
        self.note(|| Op::Teleported(at, kept_motion, None));
        self.teleported_inner(at, kept_motion, None);
    }

    /// Like [`Record::teleported`], recording the server's `abilities.flying` at the moment the
    /// accept arrived so a kept or fresh replay starts from the flight the client kept through the
    /// teleport without absorbing a post-teleport flight toggle from the same packet burst.
    pub fn teleported_with_flight(&mut self, at: [f64; 3], kept_motion: bool, flying: bool) {
        self.note(|| Op::Teleported(at, kept_motion, Some(flying)));
        self.teleported_inner(at, kept_motion, Some(flying));
    }

    fn teleported_inner(&mut self, at: [f64; 3], kept_motion: bool, flying: Option<bool>) {
        self.restart_tick();
        // What the server sent after the teleport, before it heard this accept, reaches the client
        // after the teleport: a knockback among it moves the client from where the teleport put it,
        // so it stays for the replay to apply.
        let changed = self.teleport.take().unwrap_or(self.changed);
        self.restart = Some(Restart {
            at,
            kept_motion,
            flying,
            ended: self.ended,
            changed,
        });
    }

    /// The last teleport the client accepted, once.
    pub fn take_restart(&mut self) -> Option<Restart> {
        self.restart.take()
    }

    /// Sets the backlog credit kept while no replay plays, from outside a turn (a respawn's or a
    /// level change's top-up, a reconnect's): logged, so a flag window plays it again.
    pub fn set_lag(&mut self, lag: super::LagCredit) {
        self.note(|| Op::Lag(lag));
        self.lag = lag;
    }

    /// The ticks before now say nothing about the ones after.
    pub fn clear(&mut self) {
        self.note(|| Op::Clear);
        self.ticks.clear();
        self.restart_tick();
    }

    fn restart_tick(&mut self) {
        self.current = ClientTick {
            yaw: self.current.yaw,
            pitch: self.current.pitch,
            ..ClientTick::default()
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_near_is_unseen_by_the_ticks_before_its_pong() {
        let mut r = Record::default();
        r.changed_near(4, [1, 2, 3]);
        r.changed_near(5, [7, 2, 3]);
        let near = |p: [i32; 3]| p[0] < 5;
        assert!(r.unseen_near(None, near));
        assert!(r.unseen_near(Some(3), near));
        assert!(!r.unseen_near(Some(4), near));
        assert!(r.unseen_near(Some(4), |_| true));
        // Kept until the oldest tick kept had seen it: one that ended before the pong hadn't.
        r.tick_end(0, false);
        assert!(r.pong(5, 5));
        r.tick_end(0, false);
        assert!(r.unseen_near(Some(3), near));
        for _ in 0..KEPT {
            r.tick_end(0, false);
        }
        assert!(!r.unseen_near(None, |_| true));
        // An entity gone counts anywhere.
        r.entity_gone(5);
        r.entity_gone(5);
        assert!(r.unseen_near(Some(4), |_| false));
        assert!(!r.unseen_near(Some(5), |_| false));
        // One dropped early counts for the ticks that hadn't seen it.
        for i in 0..=NEAR_KEPT as u64 {
            r.changed_near(6 + i, [100, 0, 0]);
        }
        assert!(
            r.unseen_near(Some(5), near),
            "a change dropped unseen counts"
        );
        assert!(!r.unseen_near(Some(6), near));
    }

    /// A client that never answers a ping: its ticks are taken to have seen what the server sent
    /// [`UNANSWERED`] ticks before, so a change near it no longer excuses them after that, and the
    /// changes reach the replay.
    #[test]
    fn a_client_that_never_answers_has_seen_what_is_long_past() {
        let mut r = Record::default();
        r.changed_near(1, [0, 64, 0]);
        r.changed(1, Change::Velocity([0.0, 0.4, 0.0]));
        let mut excused = 0;
        for server_tick in 1..=UNANSWERED + 2 * KEPT as u64 {
            r.pinged(server_tick);
            let seen = r.tick_end(0, false).seen;
            if r.unseen_near(seen, |_| true) {
                excused += 1;
            }
        }
        assert_eq!(r.seen(), None, "no pong was heard");
        assert_eq!(r.overdue(), Some(UNANSWERED + 2 * KEPT as u64));
        assert_eq!(excused, UNANSWERED, "the ticks before the ping was overdue");
        let last = r.ticks().last().unwrap().seen;
        assert_eq!(
            last,
            Some(2 * KEPT as u64),
            "the change of tick 1 is applied"
        );
        // An answer still counts as it did.
        assert!(r.pong(2 * KEPT as u64 + 50, UNANSWERED + 2 * KEPT as u64));
        assert_eq!(r.tick_end(0, false).seen, Some(2 * KEPT as u64 + 50));
        assert_eq!(r.overdue(), None);
        // An answer counts for the pings up to it: one far behind leaves the rest overdue.
        for server_tick in UNANSWERED + 2 * KEPT as u64 + 1..=400 {
            r.pinged(server_tick);
        }
        assert!(r.pong(2 * KEPT as u64 + 51, 400));
        assert_eq!(r.overdue(), Some(400 - (2 * KEPT as u64 + 51)));
    }

    #[test]
    fn a_tick_is_the_packets_between_two_tick_ends() {
        let mut r = Record::default();
        r.moved(Some([1.0, 2.0, 3.0]), Some((90.0, 10.0)), 1);
        let t = *r.tick_end(0b1001, true);
        assert_eq!(t.position, Some([1.0, 2.0, 3.0]));
        assert_eq!((t.yaw, t.pitch, t.flags), (90.0, 10.0, Some(1)));
        assert_eq!((t.input, t.sprinting, t.seen), (0b1001, true, None));
        // A tick without a move keeps the rotation and has no position.
        let t = *r.tick_end(0, false);
        assert_eq!((t.position, t.flags, t.yaw), (None, None, 90.0));
        assert_eq!(r.ticks().len(), 2);
    }

    #[test]
    fn pongs_say_which_server_ticks_a_client_tick_had_seen() {
        let mut r = Record::default();
        assert!(r.pong(5, 6));
        r.tick_end(0, false);
        assert!(r.pong(6, 6));
        r.tick_end(0, false);
        r.tick_end(0, false);
        let seen: Vec<_> = r.ticks().map(|t| t.seen).collect();
        assert_eq!(seen, [Some(5), Some(6), Some(6)]);
        // Never sent, answered twice, or out of order.
        assert!(!r.pong(9, 6));
        assert!(!r.pong(6, 6));
        assert!(!r.pong(4, 6));
        assert_eq!(r.seen(), Some(6));
    }

    #[test]
    fn only_the_last_two_seconds_are_kept() {
        let mut r = Record::default();
        for i in 0..KEPT + 5 {
            r.moved(Some([i as f64, 0.0, 0.0]), None, 0);
            r.tick_end(0, false);
        }
        assert_eq!(r.ticks().len(), KEPT);
        assert_eq!(r.ticks().next().unwrap().position, Some([5.0, 0.0, 0.0]));
        r.clear();
        assert_eq!(r.ticks().len(), 0);
    }

    #[test]
    fn the_replay_takes_the_ticks_it_has_not_played() {
        let mut r = Record::default();
        for i in 0..3 {
            r.moved(Some([i as f64, 0.0, 0.0]), None, 0);
            r.tick_end(0, false);
        }
        fn x(r: &Record, played: u64) -> Option<Vec<f64>> {
            r.since(played)
                .map(|t| t.map(|t| t.position.unwrap()[0]).collect())
        }
        assert_eq!(x(&r, 1), Some(vec![1.0, 2.0]));
        assert_eq!(x(&r, 3), Some(vec![]));
        // Played ahead of the record, or so far behind the ticks are gone.
        assert_eq!(x(&r, 4), None);
        r.clear();
        assert_eq!(x(&r, 2), None);
        assert_eq!(x(&r, 3), Some(vec![]));
        r.moved(Some([8.0, 0.0, 0.0]), None, 0);
        r.tick_end(0, false);
        r.moved(Some([9.0, 0.0, 0.0]), None, 0);
        r.teleported([5.0, 6.0, 7.0], false);
        // A tick that ends before the replay starts again is still one after the teleport.
        r.tick_end(0, false);
        let restart = r.take_restart().unwrap();
        assert_eq!((restart.at, restart.kept_motion), ([5.0, 6.0, 7.0], false));
        assert_eq!(r.since(restart.ended).unwrap().count(), 1);
        // The tick ended before it stays for a replay that hasn't played it; the move of the one
        // under way is gone.
        let positions: Vec<_> = r.since(3).unwrap().map(|t| t.position).collect();
        assert_eq!(positions, [Some([8.0, 0.0, 0.0]), None]);
        assert_eq!(r.take_restart(), None);
    }

    /// A knockback sent after a teleport, before the client's accept is heard: the client takes it
    /// after the teleport, so it is not among the changes the teleport leaves behind.
    #[test]
    fn a_change_sent_after_a_teleport_stays_for_the_replay_after_its_accept() {
        let mut r = Record::default();
        r.changed(3, Change::Velocity([0.0, 0.4, 0.0]));
        r.changed(3, Change::Teleport);
        r.changed(4, Change::Knockback([0.9, 0.5, 0.0]));
        assert_eq!(r.changes(), 2, "the teleport is not a change of its own");
        r.teleported([5.0, 6.0, 7.0], false);
        let restart = r.take_restart().unwrap();
        assert_eq!(restart.changed, 1);
        let after: Vec<_> = r.changes_since(restart.changed).unwrap().copied().collect();
        assert_eq!(after, [(4, Change::Knockback([0.9, 0.5, 0.0]))]);
        // An accept with no teleport heard of since the last one (the record's start, a teleport
        // sent in the tick under way): every change so far is behind it.
        r.teleported([5.0, 6.0, 7.0], false);
        assert_eq!(r.take_restart().unwrap().changed, 2);
    }

    /// A client three server ticks behind: what the server sent in those ticks isn't handled yet.
    #[test]
    fn the_changes_a_client_has_handled_end_at_what_its_last_tick_had_seen() {
        let mut r = Record::default();
        r.changed(1, Change::Effects);
        assert_eq!(r.changes_seen(), 0, "nothing answered yet");
        for tick in 1..=6 {
            r.pinged(tick);
        }
        r.changed(3, Change::Velocity([0.0, 0.4, 0.0]));
        r.changed(5, Change::Knockback([0.9, 0.5, 0.0]));
        assert!(r.pong(3, 6));
        // The answer counts from the tick it came in, once that tick has ended.
        assert_eq!(r.changes_seen(), 2);
        r.tick_end(0, false);
        assert_eq!((r.changes(), r.changes_seen()), (3, 2));
        assert!(r.pong(5, 6));
        r.tick_end(0, false);
        assert_eq!(r.changes_seen(), 3);
    }

    /// A client two changes of its effects behind: each is found by its place among the changes,
    /// and one that starts between them still has the first one's.
    #[test]
    fn what_a_change_carried_is_kept_with_its_place() {
        let effects = |slow_falling| {
            Worn::Effects(StatusFlags {
                slow_falling,
                ..StatusFlags::default()
            })
        };
        let slow = |worn: Option<&Worn>| match worn {
            Some(Worn::Effects(status)) => Some(status.slow_falling),
            _ => None,
        };
        let mut r = Record::default();
        r.wore(effects(true));
        assert!(r.worn(0, Change::Effects).is_none(), "no change heard yet");
        r.changed(3, Change::Effects);
        r.wore(effects(true));
        r.changed(4, Change::Velocity([0.0, 0.4, 0.0]));
        r.changed(5, Change::Effects);
        r.wore(effects(false));
        assert_eq!(
            [0, 1, 2, 3].map(|n| slow(r.worn(n, Change::Effects))),
            [Some(true), None, Some(false), None]
        );
        assert!(r.worn(0, Change::Velocity([0.0; 3])).is_none());
        // Handled none: what it had before the first is unknown, until it is told. One or two:
        // the first one's, the third still to come. All three: it has what the server has.
        assert_eq!(r.worn_at(0).count(), 0);
        assert_eq!(slow(r.worn_at(1).next()), Some(true));
        assert_eq!(slow(r.worn_at(2).next()), Some(true));
        assert_eq!(r.worn_at(3).count(), 0);
        assert!(!r.started());
        r.start(effects(false));
        r.start(effects(true));
        assert_eq!(slow(r.worn_at(0).next()), Some(false));
        assert_eq!(r.worn_at(3).count(), 0);
        r.made_anew();
        assert!(r.worn(0, Change::Effects).is_none() && r.worn_at(2).count() == 0);
        // Kept until every kept tick has seen it: then it is what the client had before the rest,
        // and a replay that hasn't applied it yet still finds it.
        r.changed(6, Change::Effects);
        r.wore(effects(true));
        r.changed(8, Change::Effects);
        r.wore(effects(false));
        assert!(r.pong(6, 8));
        r.tick_end(0, false);
        assert_eq!(slow(r.worn(3, Change::Effects)), Some(true));
        assert_eq!(slow(r.worn(4, Change::Effects)), Some(false));
        assert_eq!(slow(r.worn_at(4).next()), Some(true));
        assert!(r.pong(8, 8));
        for _ in 0..=KEPT {
            r.tick_end(0, false);
        }
        assert_eq!(slow(r.worn(4, Change::Effects)), Some(false));
        assert_eq!(r.worn_at(4).count(), 0);
    }

    #[test]
    fn changes_keep_the_server_tick_that_sent_them() {
        let mut r = Record::default();
        r.changed(3, Change::Velocity([0.0, 0.4, 0.0]));
        r.changed(5, Change::Effects);
        let all: Vec<_> = r.changes_since(0).unwrap().copied().collect();
        assert_eq!(
            all,
            [(3, Change::Velocity([0.0, 0.4, 0.0])), (5, Change::Effects)]
        );
        assert_eq!(r.changes_since(1).unwrap().count(), 1);
        assert!(r.changes_since(3).is_none());
        for i in 0..CHANGES_KEPT as u64 {
            r.changed(6 + i, Change::Effects);
        }
        // The first two are gone.
        assert!(r.changes_since(1).is_none());
        assert_eq!(r.changes_since(2).unwrap().count(), CHANGES_KEPT);
    }

    #[test]
    fn teleported_with_flight_captures_flight_at_accept_and_roundtrips_window_op() {
        let mut r = Record::default();
        assert!(r.take_log().is_none());
        r.teleported_with_flight([1.0, 92.5, -2.0], false, true);
        let restart = r.take_restart().unwrap();
        assert_eq!(restart.flying, Some(true));
        r.teleported([1.0, 92.5, -2.0], false);
        assert_eq!(r.take_restart().unwrap().flying, None);
        let logged = r.take_log().unwrap();
        r.stop_log();
        assert_eq!(logged.len(), 2);

        let mut replayed = Record::default();
        logged[0].apply(&mut replayed);
        let first = replayed.take_restart().unwrap();
        assert_eq!(first.flying, Some(true));
        logged[1].apply(&mut replayed);
        let second = replayed.take_restart().unwrap();
        assert_eq!(second.flying, None);

        let mut buf = super::super::window::codec::W::default();
        super::super::window::codec::put_restart(&mut buf, &first);
        super::super::window::codec::put_restart(&mut buf, &second);
        let mut reader = super::super::window::codec::R::new(&buf.0);
        assert_eq!(
            super::super::window::codec::get_restart(&mut reader).unwrap(),
            first
        );
        assert_eq!(
            super::super::window::codec::get_restart(&mut reader).unwrap(),
            second
        );
    }
}

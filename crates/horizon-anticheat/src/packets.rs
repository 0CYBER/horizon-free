//! Packets an unmodified client cannot send (docs/anticheat.md): no thresholds, no prediction.
//!
//! Each rule is read from vanilla 26.3's client; the method it comes from is named at the rule.
//! One client tick sends, in this order (`Minecraft.tick`): the hotbar slot (`MultiPlayerGameMode.tick`),
//! `handleKeybinds` (swap, drop, release, every attack, then every use), the player's `aiStep` (which may
//! send START_FALL_FLYING), `LocalPlayer.sendChanges` (the keys, then the sprint and the one move), and
//! ServerboundClientTickEndPacket. Packets sent while the client handles a server packet (a teleport's
//! accept, a pong, the rotation `handleRotatePlayer` answers with) arrive between ticks, so the order
//! rules count only the moves `sendPosition` makes (`Pos`, `PosRot`, `StatusOnly`), never a bare `Rot`.
//!
//! When unsure, a rule does not flag. After a Login or Respawn the client's own memory is new
//! (`LocalPlayer`, `ClientLevel`), so [`Packets::reset`] forgets every baseline and the rules that
//! compare with one are quiet for [`QUIET_TICKS`] client ticks: a packet still in flight from the old
//! player cannot become the baseline.

/// The world border's largest coordinate.
const MAX_COORDINATE: f64 = 30_000_000.0;
/// Client ticks after a reset in which the rules that compare with an earlier packet are quiet.
pub const QUIET_TICKS: u8 = 10;
/// `AnvilScreen`'s edit box, and `AnvilMenu.validateName`, take 50 characters (Java `char`s).
const ANVIL_NAME_LENGTH: usize = 50;
/// PlayerInput's jump bit.
const JUMP: u8 = 16;

/// What a vanilla client cannot send.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Foul {
    /// A move with a pitch beyond straight up or down (`Entity.turn` clamps it).
    Pitch(f32),
    /// A use of an item with a pitch beyond that (`MultiPlayerGameMode.useItem` sends `getXRot`).
    UsePitch(f32),
    /// A hotbar slot outside 0 to 8.
    SlotOutOfRange(i16),
    /// The hotbar slot the client sent last (`ensureHasSentCarriedItem` sends only a change).
    SlotRepeated(i16),
    /// A move, or a teleport's accept, beyond the world's limit on x or z.
    Position(f64),
    /// A vehicle moved beyond the world's limit on x or z.
    VehiclePosition(f64),
    /// A move whose flag byte has bits besides on-ground (1) and wall-collision (2)
    /// (`ServerboundMovePlayerPacket.packFlags`).
    MoveFlags(u8),
    /// A sprint command that repeats the last one (`sendIsSprintingIfNeeded` sends a change).
    SprintRepeated(bool),
    /// The same keys as last sent (`sendChanges` sends a change).
    InputRepeated(u8),
    /// A second keys packet in one client tick (`sendChanges` runs once a tick).
    TwoInputs,
    /// A predicted block action whose sequence is not above the last one
    /// (`BlockStatePredictionHandler.startPredicting` counts up from 1).
    Sequence { got: i32, last: i32 },
    /// An action the client does not predict, with a sequence (it uses the 3-argument constructor).
    SequenceNotZero(i32),
    /// A drop, release or swap away from (0,0,0) or from DOWN (`dropItem`, `releaseUsingItem`).
    FixedFields,
    /// A dig stopped that was not being dug (`continueDestroyBlock` sends it for `destroyBlockPos`).
    StopWithoutDig,
    /// A dig stopped or aborted at a block other than the one being dug.
    DigElsewhere,
    /// A packet only `handleKeybinds` sends, after the tick's move (sent before `sendChanges`).
    AfterMove,
    /// An attack after a use in one tick (`startAttack` runs before `startUseItem`).
    AttackAfterUse,
    /// A drop or offhand swap after an attack or a use (the keys are handled first).
    DropAfterUse,
    /// A use right after letting go of the use key, in one tick.
    UseAfterRelease,
    /// A glide start in a tick with no keys packet with jump after it (`aiStep` needs a fresh jump,
    /// and `sendChanges` reports it).
    GlideWithoutJump,
    /// A glide start while the last keys the client sent already held jump (needs `!wasJumping`).
    GlideJumpHeld,
    /// A second glide start in one tick.
    GlideTwice,
    /// A glide start right after a move claiming the ground (`canGlide` is false on the ground).
    GlideOnGround,
    /// A player command about another entity than the player.
    CommandEntity { got: i32, own: i32 },
    /// A riding jump's strength outside 0 to 100 (`floor(getJumpRidingScale() * 100)`).
    RidingJump(i32),
    /// A command other than a riding jump with a data value (the 2-argument constructor writes 0).
    CommandData(i32),
    /// An anvil name longer than the edit box allows.
    AnvilName(usize),
    /// A pong for a ping the server never sent, or already answered.
    PongUnasked(i32),
    /// A pong that skips an earlier ping (`handlePing` answers in arrival order).
    PongOutOfOrder(i32),
    /// A teleport accepted that the server never sent.
    TeleportUnasked(i32),
}

/// Which move packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    Pos,
    PosRot,
    Rot,
    Status,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Dig {
    /// After a reset: `isDestroying` outlives the new player, so nothing is known.
    #[default]
    Unknown,
    None,
    At([i32; 3]),
}

/// What one client tick has sent so far.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Tick {
    moved: bool,
    inputs: u8,
    glides: u8,
    /// A glide start has not yet been followed by keys with jump.
    glide_waits: bool,
    attacked: bool,
    used: bool,
    released: bool,
}

/// What the client sent last, per player.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Packets {
    /// The last slot the client itself sent, not the server's selected slot: after
    /// `ClientboundSetHeldSlot` the client sends that slot back, which is legitimate.
    slot: Option<i16>,
    /// Client ticks left in which the baselines are not judged or set.
    quiet: u8,
    sprint: Option<bool>,
    input: Option<u8>,
    sequence: Option<i32>,
    dig: Dig,
    /// The on-ground flag of the last move `sendPosition` made, until a teleport may have changed it.
    ground: Option<bool>,
    tick: Tick,
    /// The last pitch the client sent, to tell a pitch it stored from one the server set.
    sent_pitch: Option<f32>,
}

impl Packets {
    /// Remember a pitch the client sent.
    pub fn remember_pitch(&mut self, pitch: f32) {
        if pitch.is_finite() {
            self.sent_pitch = Some(pitch);
        }
    }

    /// Whether `pitch` is what the client itself last sent (stored by the server as sent).
    pub fn sent_pitch(&self, pitch: f32) -> bool {
        self.sent_pitch
            .is_some_and(|sent| (sent - pitch).abs() < 1.0e-3)
    }

    /// The client built a new player (Login, Respawn): its memory of what it sent is new.
    pub fn reset(&mut self) {
        *self = Self {
            slot: self.slot,
            quiet: QUIET_TICKS,
            ..Self::default()
        };
    }

    fn judging(&self) -> bool {
        self.quiet == 0
    }

    /// `server_set` is whether the server itself last set a pitch beyond the range, until the client
    /// turns on its own.
    fn pitch(pitch: f32, server_set: bool) -> bool {
        pitch.is_finite() && pitch.abs() > 90.0 && !server_set
    }

    fn beyond(v: f64) -> bool {
        v.abs() > MAX_COORDINATE
    }

    /// A packet only `handleKeybinds` (or `sendChanges` for the keys) sends: it cannot follow the move.
    fn keybind(&mut self, out: &mut Vec<Foul>) {
        if self.tick.moved {
            out.push(Foul::AfterMove);
        }
    }

    /// ServerboundMovePlayerPacket. `riding`: a passenger's moves are not `sendPosition`'s.
    pub fn moved(
        &mut self,
        kind: Move,
        pos: Option<[f64; 3]>,
        pitch: Option<f32>,
        flags: u8,
        server_pitch: bool,
        riding: bool,
    ) -> Vec<Foul> {
        let mut out = Vec::new();
        if flags & !3 != 0 {
            out.push(Foul::MoveFlags(flags));
        }
        if let Some([x, _, z]) = pos
            && let Some(v) = [x, z].into_iter().find(|v| Self::beyond(*v))
        {
            out.push(Foul::Position(v));
        }
        if let Some(p) = pitch
            && Self::pitch(p, server_pitch)
        {
            out.push(Foul::Pitch(p));
        }
        // A bare Rot is also what `handleRotatePlayer` answers a server rotation with, between ticks.
        if kind != Move::Rot && !riding {
            self.tick.moved = true;
            self.ground = Some(flags & 1 != 0);
        }
        out
    }

    /// ServerboundMoveVehiclePacket.
    pub fn vehicle(&mut self, pos: [f64; 3]) -> Option<Foul> {
        [pos[0], pos[2]]
            .into_iter()
            .find(|v| Self::beyond(*v))
            .map(Foul::VehiclePosition)
    }

    /// ServerboundAcceptTeleportationPacket `id`; `sent` is the newest teleport id the server sent.
    /// The client's own position may have changed with the teleport.
    pub fn accept_teleport(&mut self, id: i32, sent: i32, x: f64, z: f64) -> Vec<Foul> {
        let mut out = Vec::new();
        if id > sent {
            out.push(Foul::TeleportUnasked(id));
        }
        if let Some(v) = [x, z].into_iter().find(|v| Self::beyond(*v)) {
            out.push(Foul::Position(v));
        }
        self.ground = None;
        out
    }

    /// ServerboundSetCarriedItemPacket.
    pub fn carried(&mut self, slot: i16) -> Vec<Foul> {
        let mut out = Vec::new();
        if !(0..=8).contains(&slot) {
            out.push(Foul::SlotOutOfRange(slot));
            return out;
        }
        if self.slot == Some(slot) {
            out.push(Foul::SlotRepeated(slot));
        }
        self.slot = Some(slot);
        // `ensureHasSentCarriedItem` runs before the keys, never after the move.
        self.keybind(&mut out);
        out
    }

    /// ServerboundSwingPacket-free: ServerboundAttackPacket (`startAttack`).
    pub fn attack(&mut self) -> Vec<Foul> {
        let mut out = Vec::new();
        self.keybind(&mut out);
        if self.tick.used {
            out.push(Foul::AttackAfterUse);
        }
        self.tick.attacked = true;
        out
    }

    fn used(&mut self, out: &mut Vec<Foul>) {
        self.keybind(out);
        if self.tick.released {
            out.push(Foul::UseAfterRelease);
        }
        self.tick.used = true;
    }

    /// ServerboundInteractPacket (`startUseItem`).
    pub fn interact(&mut self) -> Vec<Foul> {
        let mut out = Vec::new();
        self.used(&mut out);
        out
    }

    fn predicted(&mut self, sequence: i32, out: &mut Vec<Foul>) {
        if !self.judging() {
            return;
        }
        match self.sequence {
            Some(last) if sequence <= last => out.push(Foul::Sequence {
                got: sequence,
                last,
            }),
            None if sequence <= 0 => out.push(Foul::Sequence {
                got: sequence,
                last: 0,
            }),
            _ => self.sequence = Some(sequence),
        }
    }

    /// ServerboundUseItemPacket (`MultiPlayerGameMode.useItem`).
    pub fn use_item(&mut self, sequence: i32, pitch: f32, server_pitch: bool) -> Vec<Foul> {
        let mut out = Vec::new();
        self.used(&mut out);
        self.predicted(sequence, &mut out);
        if Self::pitch(pitch, server_pitch) {
            out.push(Foul::UsePitch(pitch));
        }
        out
    }

    /// ServerboundUseItemOnPacket (`MultiPlayerGameMode.useItemOn`).
    pub fn use_item_on(&mut self, sequence: i32) -> Vec<Foul> {
        let mut out = Vec::new();
        self.used(&mut out);
        self.predicted(sequence, &mut out);
        out
    }

    /// ServerboundPlayerActionPacket: `action` 0 start destroy, 1 change direction, 2 abort, 3 stop
    /// destroy, 4 drop all, 5 drop item, 6 release use item, 7 swap offhand, 8 stab.
    pub fn action(
        &mut self,
        action: i32,
        pos: [i32; 3],
        direction: u8,
        sequence: i32,
    ) -> Vec<Foul> {
        let mut out = Vec::new();
        // Only the predicted ones (a dig's start and stop) take a sequence; a stab is not judged.
        if matches!(action, 1 | 2 | 4..=7) && sequence != 0 {
            out.push(Foul::SequenceNotZero(sequence));
        }
        match action {
            0 => {
                self.predicted(sequence, &mut out);
                if self.judging() {
                    self.dig = Dig::At(pos);
                }
            }
            3 => {
                self.predicted(sequence, &mut out);
                if self.judging() {
                    match self.dig {
                        Dig::None => out.push(Foul::StopWithoutDig),
                        Dig::At(at) if at != pos => out.push(Foul::DigElsewhere),
                        _ => {}
                    }
                    self.dig = Dig::None;
                }
            }
            2 => {
                if self.judging() {
                    if matches!(self.dig, Dig::At(at) if at != pos) {
                        out.push(Foul::DigElsewhere);
                    }
                    self.dig = Dig::None;
                }
            }
            4..=7 => {
                if pos != [0, 0, 0] || direction != 0 {
                    out.push(Foul::FixedFields);
                }
                // `handleKeybinds`: the swap and the drop come first, then the release, then the clicks.
                self.keybind(&mut out);
                if matches!(action, 4 | 5 | 7) && (self.tick.attacked || self.tick.used) {
                    out.push(Foul::DropAfterUse);
                }
                if action == 6 {
                    self.tick.released = true;
                }
            }
            _ => {}
        }
        out
    }

    /// ServerboundPlayerCommandPacket. `own` is the player's entity id.
    pub fn command(
        &mut self,
        id: i32,
        own: i32,
        action: i32,
        data: i32,
        riding: bool,
    ) -> Vec<Foul> {
        let mut out = Vec::new();
        if id != own {
            out.push(Foul::CommandEntity { got: id, own });
        }
        match action {
            3 if !(0..=100).contains(&data) => out.push(Foul::RidingJump(data)),
            3 => {}
            _ if data != 0 => out.push(Foul::CommandData(data)),
            _ => {}
        }
        match action {
            // START_SPRINTING, STOP_SPRINTING.
            1 | 2 => {
                let start = action == 1;
                if self.judging() {
                    if self.sprint == Some(start) {
                        out.push(Foul::SprintRepeated(start));
                    }
                    self.sprint = Some(start);
                }
            }
            // START_FALL_FLYING, from `aiStep`: before the keys of this tick are sent.
            6 => {
                self.keybind(&mut out);
                if self.tick.glides > 0 {
                    out.push(Foul::GlideTwice);
                }
                self.tick.glides = self.tick.glides.saturating_add(1);
                self.tick.glide_waits = true;
                if self.judging() && self.input.is_some_and(|keys| keys & JUMP != 0) {
                    out.push(Foul::GlideJumpHeld);
                }
                if !riding && self.ground == Some(true) {
                    out.push(Foul::GlideOnGround);
                }
            }
            _ => {}
        }
        out
    }

    /// ServerboundPlayerInputPacket.
    pub fn input(&mut self, keys: u8) -> Vec<Foul> {
        let mut out = Vec::new();
        self.keybind(&mut out);
        self.tick.inputs = self.tick.inputs.saturating_add(1);
        if self.tick.inputs > 1 {
            out.push(Foul::TwoInputs);
        }
        if self.judging() {
            if self.input == Some(keys) {
                out.push(Foul::InputRepeated(keys));
            }
            self.input = Some(keys);
        }
        if keys & JUMP != 0 {
            self.tick.glide_waits = false;
        }
        out
    }

    /// ServerboundRenameItemPacket.
    pub fn rename(&mut self, name: &str) -> Option<Foul> {
        let length = name.encode_utf16().count();
        (length > ANVIL_NAME_LENGTH).then_some(Foul::AnvilName(length))
    }

    /// ServerboundClientTickEndPacket: the client tick is over.
    pub fn tick_end(&mut self) -> Option<Foul> {
        let glide = self.tick.glide_waits.then_some(Foul::GlideWithoutJump);
        self.tick = Tick::default();
        self.quiet = self.quiet.saturating_sub(1);
        glide
    }
}

/// Where a pong falls in the pings the server sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pong {
    /// The oldest ping waiting.
    Oldest,
    /// A later one: an earlier ping is still unanswered.
    Skipped,
    /// None the server sent (or any it still holds).
    Unknown,
}

/// A pong's foul, given where it falls. `forgot` is whether the server's list of pings ever dropped one
/// (so an unknown id may be an old one).
pub fn pong(id: i32, at: Pong, forgot: bool) -> Option<Foul> {
    match at {
        Pong::Oldest => None,
        Pong::Skipped => Some(Foul::PongOutOfOrder(id)),
        Pong::Unknown => (!forgot).then_some(Foul::PongUnasked(id)),
    }
}

#[cfg(test)]
mod tests;

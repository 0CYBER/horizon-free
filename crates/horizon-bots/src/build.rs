//! `--behaviour build`: the load a block log and chat moderation add. Each bot flies to its own spot on a grid
//! over the spawn, places a chest, then places and breaks stone in a 3 × 5 floor under itself, moves a stack into
//! or out of the chest now and then, chats and sends `/msg`, each at its own rate. It works in the air, so it
//! needs creative mode and no terrain. The same seed gives the same actions at the same ticks after the bot
//! arrives.
use super::Random;
use horizon_protocol::{
    buf::Reader,
    ids,
    item::Stack,
    packets::play::{self, LastSeenUpdate, Serverbound},
};
use std::{
    collections::HashMap,
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

/// Item ids of the pinned version (26.3's item registry).
const STONE: i32 = 1;
const COBBLESTONE: i32 = 62;
const CHEST: i32 = 404;
/// Blocks between two bots' spots: a floor is 5 blocks across, so no two bots' blocks touch.
const SPACING: f64 = 8.0;
/// The floor under the bot: x from -2 to 0 and z from -2 to 2 of its block. The chest is at x + 2.
const CELLS: usize = 15;
/// Ticks from opening the chest to clicking in it: the server's OpenScreen has to arrive.
const CHEST_CLICK_AFTER: u64 = 10;
/// Ticks from placing the chest to the first action.
const SETTLE: u64 = 20;
/// ContainerInput.SWAP.
const SWAP: i32 = 2;
/// The hotbar slots: stone in 0, the chest in 1, the stack that goes in and out of the chest in 2.
const GOODS_SLOT: i8 = 2;

/// How often a bot does each thing; 0 turns it off.
#[derive(Clone, Copy, Debug)]
pub struct Rates {
    /// Blocks placed or broken a second.
    pub blocks_per_second: f64,
    /// Seconds between two visits to the chest.
    pub chest_every: f64,
    /// Seconds between two chat lines.
    pub chat_every: f64,
    /// Seconds between two `/msg`.
    pub msg_every: f64,
}

impl Default for Rates {
    fn default() -> Self {
        Self {
            blocks_per_second: 2.0,
            chest_every: 20.0,
            chat_every: 10.0,
            msg_every: 30.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Place(usize),
    Break(usize),
    OpenChest,
    /// Swap the chest's first slot with the goods: they go in on one visit and come out on the next.
    ClickChest,
    Chat,
    /// `/msg` to the bot with this index.
    Msg(usize),
}

/// Something done every `period` ticks (0: never), first at a random tick of the first period.
struct Every {
    period: u64,
    next: u64,
}

impl Every {
    fn new(seconds: f64, random: &mut Random) -> Self {
        let period = (seconds * 20.0).round() as u64;
        let next = if period == 0 {
            u64::MAX
        } else {
            random.next() % period
        };
        Self { period, next }
    }
    fn due(&mut self, tick: u64) -> bool {
        let due = tick == self.next;
        if due {
            self.next += self.period;
        }
        due
    }
}

/// What one bot does, tick by tick.
pub struct Schedule {
    random: Random,
    index: usize,
    bots: usize,
    tick: u64,
    /// Thousandths of a block a tick, and those saved up: 20 000 is one block.
    block_rate: u64,
    block_credit: u64,
    /// The cells that have a block.
    filled: [bool; CELLS],
    chest: Every,
    click_at: Option<u64>,
    chat: Every,
    msg: Every,
}

impl Schedule {
    pub fn new(rates: Rates, seed: u64, index: usize, bots: usize) -> Self {
        let mut random = Random(seed ^ (index as u64 + 1).wrapping_mul(0x9E6C_63D0_876A_9A47));
        Self {
            index,
            bots,
            tick: 0,
            block_rate: (rates.blocks_per_second * 1000.0).round() as u64,
            block_credit: random.next() % 20_000,
            filled: [false; CELLS],
            chest: Every::new(rates.chest_every, &mut random),
            click_at: None,
            chat: Every::new(rates.chat_every, &mut random),
            msg: Every::new(rates.msg_every, &mut random),
            random,
        }
    }

    /// The next tick's actions.
    pub fn tick(&mut self) -> Vec<Action> {
        let tick = self.tick;
        self.tick += 1;
        let mut actions = Vec::new();
        self.block_credit += self.block_rate;
        while self.block_credit >= 20_000 {
            self.block_credit -= 20_000;
            let cell = (self.random.next() % CELLS as u64) as usize;
            actions.push(if self.filled[cell] {
                Action::Break(cell)
            } else {
                Action::Place(cell)
            });
            self.filled[cell] = !self.filled[cell];
        }
        if self.click_at == Some(tick) {
            self.click_at = None;
            actions.push(Action::ClickChest);
        }
        if self.chest.due(tick) {
            self.click_at = Some(tick + CHEST_CLICK_AFTER);
            actions.push(Action::OpenChest);
        }
        if self.chat.due(tick) {
            actions.push(Action::Chat);
        }
        if self.msg.due(tick) {
            // Another bot; a lone bot writes to itself.
            let others = self.bots.saturating_sub(1).max(1) as u64;
            let step = 1 + (self.random.next() % others) as usize;
            actions.push(Action::Msg((self.index + step) % self.bots.max(1)));
        }
        actions
    }
}

/// What the server has told a build bot, and what it sent.
#[derive(Default)]
pub struct Seen {
    /// The bot's own cells (and its chest's), each with the block state the server last gave it (0: air).
    watched: Mutex<HashMap<[i32; 3], i32>>,
    /// Times one of those cells changed state, as the server told it: the changes that really happened.
    pub block_changes: AtomicU64,
    /// The window the server last opened for the bot, until it clicks in it.
    window: Mutex<Option<i32>>,
    pub chests_opened: AtomicU64,
    pub chat_lines: AtomicU64,
    pub msgs: AtomicU64,
}

impl Seen {
    /// A play packet from the server.
    pub fn packet(&self, id: i32, body: &[u8]) {
        use ids::play::clientbound as cb;
        if id == cb::OPEN_SCREEN {
            if let Ok(window) = Reader::new(body).varint() {
                *super::lock(&self.window) = Some(window);
                self.chests_opened.fetch_add(1, Ordering::Relaxed);
            }
            return;
        }
        if id != cb::BLOCK_UPDATE && id != cb::SECTION_BLOCKS_UPDATE {
            return;
        }
        let mut watched = super::lock(&self.watched);
        if watched.is_empty() {
            return;
        }
        let mut set = |pos: [i32; 3], state: i32| {
            if let Some(old) = watched.get_mut(&pos)
                && *old != state
            {
                *old = state;
                self.block_changes.fetch_add(1, Ordering::Relaxed);
            }
        };
        match play::Clientbound::decode(id, body) {
            Ok(play::Clientbound::BlockUpdate(p)) => set(p.pos, p.state),
            Ok(play::Clientbound::SectionBlocksUpdate(p)) => {
                let base = p.section.map(|v| v * 16);
                for change in p.changes {
                    let at = |shift: u32| ((change >> shift) & 15) as i32;
                    let pos = [base[0] + at(8), base[1] + at(0), base[2] + at(4)];
                    set(pos, (change >> 12) as i32);
                }
            }
            _ => {}
        }
    }
}

/// A build bot: where it works and what it does there.
pub struct Builder {
    schedule: Schedule,
    name: String,
    /// The spot it has set up at, and the ticks since.
    at: Option<([f64; 3], u64)>,
    said: u64,
}

impl Builder {
    pub fn new(rates: Rates, seed: u64, index: usize, bots: usize, name: &str) -> Self {
        Self {
            schedule: Schedule::new(rates, seed, index, bots),
            name: name.into(),
            at: None,
            said: 0,
        }
    }

    /// The bot's spot: its place on a square grid centred on `anchor`, at height `cruise`.
    fn spot(&self, anchor: [f64; 3], cruise: f64) -> [f64; 3] {
        let (index, bots) = (self.schedule.index, self.schedule.bots);
        let side = (bots as f64).sqrt().ceil().max(1.0) as usize;
        let offset = |n: usize| (n as f64 - (side / 2) as f64) * SPACING;
        [
            anchor[0].floor() + 0.5 + offset(index % side),
            cruise,
            anchor[2].floor() + 0.5 + offset(index / side),
        ]
    }

    /// One tick of a bot holding its chunk at cruising height: fly to the spot, or work there. Returns the
    /// packets to send before the tick's move.
    pub fn tick(
        &mut self,
        pos: &mut [f64; 3],
        anchor: [f64; 3],
        cruise: f64,
        sequence: &mut i32,
        seen: &Seen,
    ) -> Vec<Vec<u8>> {
        let spot = self.spot(anchor, cruise);
        let (dx, dz) = (spot[0] - pos[0], spot[2] - pos[2]);
        let distance = dx.hypot(dz);
        if distance > 1e-6 {
            let step = 0.28_f64.min(distance);
            pos[0] += dx / distance * step;
            pos[2] += dz / distance * step;
            return Vec::new();
        }
        let block = spot.map(|v| v.floor() as i32);
        let chest = [block[0] + 2, block[1] - 1, block[2]];
        let cell = |i: usize| {
            [
                block[0] - 2 + (i % 3) as i32,
                block[1] - 1,
                block[2] - 2 + (i / 3) as i32,
            ]
        };
        let mut out = Vec::new();
        // A new spot (the first, or a /tp moved the bot): its hands, then the chest.
        if self.at.is_none_or(|(old, _)| old != spot) {
            self.at = Some((spot, 0));
            let mut watched = super::lock(&seen.watched);
            watched.clear();
            watched.extend((0..CELLS).map(cell).chain([chest]).map(|p| (p, 0)));
            drop(watched);
            self.schedule.filled = [false; CELLS];
            for (slot, item) in [(36, STONE), (37, CHEST), (38, COBBLESTONE)] {
                out.push(
                    Serverbound::SetCreativeModeSlot(play::SetCreativeModeSlot {
                        slot,
                        item: Some(Stack::new(item, 64)),
                    })
                    .encode(),
                );
            }
            place_chest(chest, sequence, &mut out);
        }
        let Some((_, since)) = &mut self.at else {
            return out;
        };
        *since += 1;
        if *since <= SETTLE {
            return out;
        }
        for action in self.schedule.tick() {
            match action {
                Action::Place(i) => out.push(use_on(cell(i), sequence)),
                Action::Break(i) => {
                    *sequence += 1;
                    out.push(
                        Serverbound::PlayerAction(play::PlayerAction {
                            // START_DESTROY_BLOCK: in creative the block breaks at once.
                            action: 0,
                            pos: cell(i),
                            direction: 1,
                            sequence: *sequence,
                        })
                        .encode(),
                    );
                }
                Action::OpenChest => {
                    *super::lock(&seen.window) = None;
                    if super::lock(&seen.watched).get(&chest) == Some(&0) {
                        // It never got there (something was in the way): try again.
                        place_chest(chest, sequence, &mut out);
                    } else {
                        out.push(use_on(chest, sequence));
                    }
                }
                Action::ClickChest => {
                    if let Some(window) = super::lock(&seen.window).take() {
                        out.push(
                            Serverbound::ContainerClick(play::ContainerClick {
                                container: window,
                                state: 0,
                                slot: 0,
                                button: GOODS_SLOT,
                                input: SWAP,
                                changed: Vec::new(),
                                carried: None,
                            })
                            .encode(),
                        );
                        out.push(
                            Serverbound::ContainerClose(play::ContainerClose { container: window })
                                .encode(),
                        );
                    }
                }
                Action::Chat => {
                    self.said += 1;
                    seen.chat_lines.fetch_add(1, Ordering::Relaxed);
                    let timestamp = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map_or(0, |d| d.as_millis() as i64);
                    out.push(
                        Serverbound::Chat(play::Chat {
                            message: format!("{} is building, line {}", self.name, self.said),
                            timestamp,
                            salt: 0,
                            signature: None,
                            last_seen: LastSeenUpdate {
                                offset: 0,
                                acknowledged: [0; 3],
                                checksum: 0,
                            },
                        })
                        .encode(),
                    );
                }
                Action::Msg(to) => {
                    seen.msgs.fetch_add(1, Ordering::Relaxed);
                    let prefix = self.name.trim_end_matches(|c: char| c.is_ascii_digit());
                    out.push(
                        Serverbound::ChatCommand(play::ChatCommand {
                            command: format!("msg {prefix}{to} hello from {}", self.name),
                        })
                        .encode(),
                    );
                }
            }
        }
        out
    }
}

/// Right-click the top of `pos` with the main hand: on air, the held block goes there.
fn use_on(pos: [i32; 3], sequence: &mut i32) -> Vec<u8> {
    *sequence += 1;
    Serverbound::UseItemOn(play::UseItemOn {
        hand: 0,
        pos,
        face: 1,
        cursor: [0.5, 1.0, 0.5],
        inside: false,
        world_border: false,
        sequence: *sequence,
    })
    .encode()
}

fn place_chest(pos: [i32; 3], sequence: &mut i32, out: &mut Vec<Vec<u8>>) {
    let select = |slot| Serverbound::SetCarriedItem(play::SetCarriedItem { slot }).encode();
    out.extend([select(1), use_on(pos, sequence), select(0)]);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minute at the default rates: 2 block changes a second, a chest visit every 20 s, chat every 10 s and a
    /// `/msg` every 30 s; the same seed repeats it.
    #[test]
    fn the_schedule_keeps_its_rates_and_repeats_from_its_seed() {
        let run = |seed: u64| -> Vec<(u64, Action)> {
            let mut schedule = Schedule::new(Rates::default(), seed, 3, 10);
            (0..1200)
                .flat_map(|tick| schedule.tick().into_iter().map(move |a| (tick, a)))
                .collect()
        };
        let actions = run(12345);
        assert_eq!(actions, run(12345));
        assert_ne!(actions, run(54321));
        let count = |f: fn(&Action) -> bool| actions.iter().filter(|(_, a)| f(a)).count();
        assert_eq!(
            count(|a| matches!(a, Action::Place(_) | Action::Break(_))),
            120
        );
        assert_eq!(count(|a| *a == Action::OpenChest), 3);
        assert_eq!(count(|a| *a == Action::Chat), 6);
        assert_eq!(count(|a| matches!(a, Action::Msg(_))), 2);
        // A cell is broken only once it has a block, and placed into only when empty.
        let mut filled = [false; CELLS];
        for (_, action) in &actions {
            match *action {
                Action::Place(cell) => assert!(!std::mem::replace(&mut filled[cell], true)),
                Action::Break(cell) => assert!(std::mem::replace(&mut filled[cell], false)),
                Action::Msg(to) => assert!(to < 10 && to != 3),
                _ => {}
            }
        }
        // The click follows its open by half a second.
        let (opened, _) = actions
            .iter()
            .find(|(_, a)| *a == Action::OpenChest)
            .unwrap();
        assert!(actions.contains(&(opened + 10, Action::ClickChest)));
    }
}

//! A normal 20 Hz client in a provisioned survival arena. Each bot gets a
//! floor, a chest, and an eight-block plot. The harness supplies the hotbar
//! and uses the server's own teleport, spawnpoint, and respawn mechanics.
use super::{Random, play};
use horizon_protocol::item::Stack;
use serde_json::{Value, json};

const CYCLE: u64 = 250;

#[derive(Clone, Copy)]
pub(super) enum Action {
    Move,
    Place,
    Dig,
    Craft,
    OpenChest,
    Deposit,
    Withdraw,
    PlaceShulker,
    OpenShulker,
    FillShulker,
    DigShulker,
    Eat,
    Drop,
    Respawn,
}

const ACTIONS: [&str; 14] = [
    "move",
    "place",
    "dig",
    "craft",
    "open_chest",
    "deposit",
    "withdraw",
    "place_shulker",
    "open_shulker",
    "fill_shulker",
    "dig_shulker",
    "eat",
    "drop",
    "respawn",
];

#[derive(Default)]
pub(super) struct Counts {
    pub(super) sent: [u64; ACTIONS.len()],
    pub(super) opened: u64,
    pub(super) picked_up: u64,
    pub(super) ate: u64,
    pub(super) crafted: u64,
    pub(super) respawned: u64,
    pub(super) block_updates: u64,
    deposits: u64,
    withdrawals: u64,
    shulker_fills: u64,
}

impl Counts {
    pub(super) fn add(&mut self, other: &Self) {
        for (total, count) in self.sent.iter_mut().zip(other.sent) {
            *total += count;
        }
        self.opened += other.opened;
        self.picked_up += other.picked_up;
        self.ate += other.ate;
        self.crafted += other.crafted;
        self.respawned += other.respawned;
        self.block_updates += other.block_updates;
        self.deposits += other.deposits;
        self.withdrawals += other.withdrawals;
        self.shulker_fills += other.shulker_fills;
    }

    pub(super) fn report(&self) -> Value {
        let actions: serde_json::Map<_, _> = ACTIONS
            .iter()
            .zip(self.sent)
            .map(|(&name, count)| (name.to_owned(), json!(count)))
            .collect();
        json!({
            "actions": actions,
            "total": self.sent.iter().sum::<u64>(),
            "server_events": {
                "opened": self.opened, "picked_up": self.picked_up, "ate": self.ate,
                "craft_output_updates": self.crafted, "respawned": self.respawned,
                "plot_block_updates": self.block_updates, "deposits": self.deposits,
                "withdrawals": self.withdrawals, "shulker_fills": self.shulker_fills,
            },
        })
    }
}

#[derive(Default)]
struct Window {
    id: i32,
    state: i32,
    items: Vec<Option<Stack>>,
}

#[derive(Default)]
pub(super) struct State {
    pub(super) counts: Counts,
    plot: Option<[i32; 3]>,
    entity: Option<i32>,
    eating: Option<i32>,
    kit: [Option<i32>; 8],
    transfer: Option<(Action, i32, i32)>,
    dead: bool,
    respawn_requested: bool,
    inventory: Window,
    menu: Option<Window>,
}

impl State {
    pub(super) fn packet(&mut self, packet: play::Clientbound) {
        use play::Clientbound as C;
        match packet {
            C::Login(p) => self.entity = Some(p.player_id),
            C::OpenScreen(p) => {
                self.menu = Some(Window {
                    id: p.container,
                    ..Default::default()
                });
                self.counts.opened += 1;
            }
            C::ContainerClose(p) => {
                if self
                    .menu
                    .as_ref()
                    .is_some_and(|menu| menu.id == p.container)
                {
                    self.menu = None;
                }
            }
            C::ContainerSetContent(p) => {
                if let Some(window) = self.window(p.container) {
                    window.state = p.state;
                    window.items = p.items;
                }
            }
            C::ContainerSetSlot(p) => {
                let result = p.container == 0 && p.slot == 0 && p.item.is_some();
                if let Some(window) = self.window(p.container) {
                    window.state = p.state;
                    if let Ok(slot) = usize::try_from(p.slot)
                        && slot < 256
                    {
                        if slot >= window.items.len() {
                            window.items.resize_with(slot + 1, || None);
                        }
                        window.items[slot] = p.item;
                    }
                }
                self.counts.crafted += u64::from(result);
            }
            C::SetPlayerInventory(p) if (0..36).contains(&p.slot) => {
                self.inventory.items.resize_with(46, || None);
                let slot = if p.slot < 9 { p.slot + 36 } else { p.slot };
                self.inventory.items[slot as usize] = p.item;
            }
            C::SetHealth(p) => {
                self.dead = p.health <= 0.0;
                if self.dead {
                    self.eating = None;
                }
            }
            C::Respawn(_) => {
                self.counts.respawned += u64::from(self.respawn_requested);
                self.respawn_requested = false;
                self.dead = false;
                self.menu = None;
            }
            C::TakeItemEntity(p) if self.entity == Some(p.player) => self.counts.picked_up += 1,
            C::BlockUpdate(p)
                if self.plot.is_some_and(|[x, y, z]| {
                    (x..=x + 1).contains(&p.pos[0]) && p.pos[1] == y && p.pos[2] == z + 2
                }) =>
            {
                self.counts.block_updates += 1
            }
            _ => {}
        }
        self.observe_actions();
    }

    fn observe_actions(&mut self) {
        for (slot, kind) in self.kit.iter_mut().enumerate() {
            if kind.is_none() {
                *kind = self
                    .inventory
                    .items
                    .get(36 + slot)
                    .and_then(Option::as_ref)
                    .map(|stack| stack.item);
            }
        }
        if self
            .eating
            .is_some_and(|before| self.inventory_count(42) < before)
        {
            self.counts.ate += 1;
            self.eating = None;
        }
        if let Some((action, window, before)) = self.transfer
            && let Some(menu) = self.menu.as_ref().filter(|menu| menu.id == window)
        {
            let after = menu_count(menu);
            match action {
                Action::Deposit if after > before => self.counts.deposits += 1,
                Action::Withdraw if after < before => self.counts.withdrawals += 1,
                Action::FillShulker if after > before => self.counts.shulker_fills += 1,
                _ => return,
            }
            self.transfer = None;
        }
    }

    fn inventory_count(&self, slot: usize) -> i32 {
        self.inventory
            .items
            .get(slot)
            .and_then(Option::as_ref)
            .map_or(0, |stack| stack.count)
    }

    fn kit_menu_slot(&self, kit: usize) -> Option<i16> {
        let item = self.kit[kit]?;
        self.menu
            .as_ref()?
            .items
            .iter()
            .enumerate()
            .skip(27)
            .find_map(|(slot, stack)| {
                stack
                    .as_ref()
                    .filter(|stack| stack.item == item)
                    .map(|_| slot as i16)
            })
    }

    fn kit_shulker_slot(&self) -> Option<usize> {
        let item = self.kit[3]?;
        (9..45).find(|&slot| {
            self.inventory
                .items
                .get(slot)
                .and_then(Option::as_ref)
                .is_some_and(|stack| stack.item == item)
        })
    }

    fn window(&mut self, id: i32) -> Option<&mut Window> {
        if id == 0 {
            Some(&mut self.inventory)
        } else {
            self.menu.as_mut().filter(|menu| menu.id == id)
        }
    }

    fn inventory_click(&self, slot: i16, button: i8, input: i32) -> play::Serverbound {
        click(&self.inventory, slot, button, input)
    }

    fn menu_slot(&self, from: usize, to: usize) -> Option<usize> {
        let window = self.menu.as_ref()?;
        (from..to).find(|&slot| window.items.get(slot).is_some_and(Option::is_some))
    }
}

pub(super) struct Survival {
    plot: [i32; 3],
    delay: u64,
    step: u64,
    pace: f64,
    sequence: i32,
}

impl Survival {
    pub(super) fn new(base: [i32; 3], index: usize, rng: &mut Random) -> Self {
        let mut plot = base;
        plot[0] += 8 * (index % 5) as i32;
        plot[2] += 8 * (index / 5) as i32;
        Self {
            plot,
            delay: rng.next() % 32,
            step: 0,
            pace: 0.08 + 0.03 * rng.unit(),
            sequence: 0,
        }
    }

    pub(super) fn tick(
        &mut self,
        pos: &mut [f64; 3],
        state: &mut State,
        send: &impl Fn(Vec<u8>) -> bool,
    ) -> bool {
        let [x, y, z] = self.plot;
        let centre = [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5];
        if state.dead {
            self.step = 0;
            if !state.respawn_requested
                && self.act(
                    state,
                    send,
                    Action::Respawn,
                    play::Serverbound::ClientCommand(play::ClientCommand { action: 0 }),
                )
            {
                state.respawn_requested = true;
            }
            return false;
        }
        if (pos[0] - centre[0]).abs() > 2.0
            || (pos[1] - centre[1]).abs() > 0.2
            || (pos[2] - centre[2]).abs() > 4.0
        {
            return false;
        }
        state.plot = Some(self.plot);
        if self.delay != 0 {
            self.delay -= 1;
            return true;
        }
        let phase = self.step % CYCLE;
        self.step += 1;
        let target = [x, y, z + 2];
        let shulker = [x + 1, y, z + 2];
        let event = match phase {
            0..=14 => {
                pos[2] = (pos[2] - self.pace).max(centre[2] - 1.2);
                None
            }
            15..=28 => {
                pos[2] = (pos[2] + self.pace).min(centre[2]);
                None
            }
            29 => {
                pos[2] = centre[2];
                None
            }
            30 => {
                send(select(0).encode());
                None
            }
            33 => Some((Action::Place, self.use_on([x, y - 1, z + 2]))),
            43 => Some((Action::Dig, self.action(target, 0))),
            60 => Some((Action::Dig, self.action(target, 3))),
            64 if state.menu.is_none() => Some((Action::Craft, state.inventory_click(37, 0, 0))),
            68 if state.menu.is_none() => Some((Action::Craft, state.inventory_click(1, 1, 0))),
            72 if state.menu.is_none() => Some((Action::Craft, state.inventory_click(37, 0, 0))),
            77 if state.menu.is_none() => Some((Action::Craft, state.inventory_click(0, 0, 1))),
            83 => Some((Action::OpenChest, self.use_on([x + 1, y, z]))),
            92 => state
                .menu
                .as_ref()
                .zip(state.kit_menu_slot(2))
                .map(|(menu, slot)| (Action::Deposit, click(menu, slot, 0, 1))),
            100 => state.menu_slot(0, 27).and_then(|slot| {
                state
                    .menu
                    .as_ref()
                    .map(|menu| (Action::Withdraw, click(menu, slot as i16, 0, 1)))
            }),
            108 | 139 => {
                state.transfer = None;
                if let Some(menu) = state.menu.take() {
                    send(
                        play::Serverbound::ContainerClose(play::ContainerClose {
                            container: menu.id,
                        })
                        .encode(),
                    );
                }
                None
            }
            109 => {
                if let Some(slot @ 9..=35) = state.kit_shulker_slot() {
                    send(state.inventory_click(slot as i16, 3, 2).encode());
                }
                None
            }
            111 => {
                let slot = state
                    .kit_shulker_slot()
                    .filter(|slot| *slot >= 36)
                    .map_or(3, |slot| (slot - 36) as i16);
                send(select(slot).encode());
                None
            }
            115 => Some((Action::PlaceShulker, self.use_on([x + 1, y - 1, z + 2]))),
            124 => Some((Action::OpenShulker, self.use_on(shulker))),
            129 => {
                if let Some((menu, slot)) = state.menu.as_ref().zip(state.menu_slot(0, 27)) {
                    send(click(menu, slot as i16, 0, 1).encode());
                }
                None
            }
            134 => state
                .menu
                .as_ref()
                .zip(state.kit_menu_slot(4))
                .map(|(menu, slot)| (Action::FillShulker, click(menu, slot, 0, 1))),
            142 => {
                send(select(5).encode());
                None
            }
            146 => Some((Action::DigShulker, self.action(shulker, 0))),
            169 => Some((Action::DigShulker, self.action(shulker, 3))),
            173 => {
                send(select(6).encode());
                None
            }
            176 => {
                self.sequence += 1;
                let before = state.inventory_count(42);
                state.eating = (before > 0).then_some(before);
                Some((
                    Action::Eat,
                    play::Serverbound::UseItem(play::UseItem {
                        hand: 0,
                        sequence: self.sequence,
                        yaw: 0.0,
                        pitch: 0.0,
                    }),
                ))
            }
            213 => {
                send(select(7).encode());
                None
            }
            215 => Some((Action::Drop, self.action([0; 3], 5))),
            216..=235 => {
                pos[2] = (pos[2] + self.pace).min(centre[2] + 2.0);
                None
            }
            236..=249 => {
                pos[2] = (pos[2] - 0.14).max(centre[2]);
                None
            }
            _ => None,
        };
        if let Some((action, packet)) = event
            && self.act(state, send, action, packet)
            && matches!(
                action,
                Action::Deposit | Action::Withdraw | Action::FillShulker
            )
            && let Some(menu) = &state.menu
        {
            state.transfer = Some((action, menu.id, menu_count(menu)));
        }
        true
    }

    fn act(
        &self,
        state: &mut State,
        send: &impl Fn(Vec<u8>) -> bool,
        action: Action,
        packet: play::Serverbound,
    ) -> bool {
        if send(packet.encode()) {
            state.counts.sent[action as usize] += 1;
            true
        } else {
            false
        }
    }

    fn use_on(&mut self, pos: [i32; 3]) -> play::Serverbound {
        self.sequence += 1;
        play::Serverbound::UseItemOn(play::UseItemOn {
            hand: 0,
            pos,
            face: 1,
            cursor: [0.5, 1.0, 0.5],
            inside: false,
            world_border: false,
            sequence: self.sequence,
        })
    }

    fn action(&mut self, pos: [i32; 3], action: i32) -> play::Serverbound {
        self.sequence += 1;
        play::Serverbound::PlayerAction(play::PlayerAction {
            action,
            pos,
            direction: 1,
            sequence: self.sequence,
        })
    }
}

fn menu_count(menu: &Window) -> i32 {
    menu.items
        .iter()
        .take(27)
        .flatten()
        .map(|stack| stack.count)
        .sum()
}

fn select(slot: i16) -> play::Serverbound {
    play::Serverbound::SetCarriedItem(play::SetCarriedItem { slot })
}

fn click(window: &Window, slot: i16, button: i8, input: i32) -> play::Serverbound {
    play::Serverbound::ContainerClick(play::ContainerClick {
        container: window.id,
        state: window.state,
        slot,
        button,
        input,
        changed: Vec::new(),
        carried: None,
    })
}

//! Inventory interaction check (`[anticheat.inventory]`, default `log_only`):
//! detects impossible container click bursts, and clicks between which the player went on
//! sprinting. Times are the client's own ticks, so a lag spike's backlog is judged as it was played.
//! Zero heap allocations.
use crate::InventoryConfig;
use std::hash::{DefaultHasher, Hash, Hasher};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InventoryFoul {
    pub clicks_in_window: u16,
    pub moving_while_open: bool,
}

/// One `ServerboundContainerClickPacket`, as far as this check reads it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContainerClick<'a> {
    pub slot: i16,
    pub button: i8,
    /// `ContainerInput`'s id.
    pub input: i32,
    /// The item in the clicked slot before the click.
    pub item: Option<&'a str>,
}

const QUICK_MOVE: i32 = 1;
const SWAP: i32 = 2;
const THROW: i32 = 4;
const QUICK_CRAFT: i32 = 5;

#[derive(Clone, Debug, Default)]
pub struct InventoryTracker {
    window_start: u64,
    clicks_in_window: u16,
    /// The last quick move: its tick and its item's hash.
    quick_move: Option<(u64, u64)>,
    /// The last click's slot, button and input, when a key made it.
    key: Option<(i16, i8, i32)>,
    /// The client ticks the player sprinted and moved on in since a click, all of them.
    sprinted: Option<u8>,
    /// Clicks heard after such ticks that the game has not handled yet.
    sprinting_clicks: u8,
}

/// An open screen lets go of the movement keys, so vanilla's client stops sprinting in its next
/// tick: it can't sprint on for this many between two clicks.
const SPRINTED_TICKS: u8 = 2;

impl InventoryTracker {
    /// A click as it arrives, among the packets that say whether the player sprints.
    pub fn arrived(&mut self) {
        if self.sprinted.is_some_and(|ticks| ticks >= SPRINTED_TICKS) {
            self.sprinting_clicks = self.sprinting_clicks.saturating_add(1);
        }
        self.sprinted = Some(0);
    }

    /// A client tick ended in which the player was `sprinting` and moved, or not.
    pub fn tick_end(&mut self, sprinting: bool) {
        self.sprinted = (self.sprinted)
            .filter(|_| sprinting)
            .map(|ticks| ticks.saturating_add(1));
    }

    /// [`Self::on_click`] for each action of the player. `AbstractContainerScreen` sends many
    /// packets for some of them, and those count once:
    /// - a drag (`quickCraftToSlots`): a start, one packet for each slot, and an end;
    /// - a Shift double-click (`handleDoublePress`): a quick move of each stack of one item, sent
    ///   in one tick;
    /// - a held drop or hotbar key: the same click again at the keyboard's repeat rate.
    pub fn on_packet(
        &mut self,
        tick: u64,
        click: ContainerClick<'_>,
        cfg: &InventoryConfig,
    ) -> Option<InventoryFoul> {
        let key =
            matches!(click.input, SWAP | THROW).then_some((click.slot, click.button, click.input));
        let repeated_key = key.is_some() && self.key == key;
        self.key = key;
        let quick_move = click
            .item
            .filter(|_| click.input == QUICK_MOVE)
            .map(|item| {
                let mut hash = DefaultHasher::new();
                item.hash(&mut hash);
                (tick, hash.finish())
            });
        let same_quick_move = quick_move.is_some() && self.quick_move == quick_move;
        self.quick_move = quick_move;
        let sprinting = self.sprinting_clicks > 0;
        self.sprinting_clicks = self.sprinting_clicks.saturating_sub(1);
        // `getQuickcraftHeader`: 0 starts a drag, 1 adds a slot, 2 ends it.
        let drag_step = click.input == QUICK_CRAFT && matches!(click.button & 3, 1 | 2);
        if !sprinting && (repeated_key || same_quick_move || drag_step) {
            return None;
        }
        self.on_click(tick, sprinting, cfg)
    }

    pub fn on_click(
        &mut self,
        tick: u64,
        sprinting: bool,
        cfg: &InventoryConfig,
    ) -> Option<InventoryFoul> {
        if crate::second_over(self.window_start, tick) || self.clicks_in_window == 0 {
            self.window_start = tick;
            self.clicks_in_window = 1;
        } else {
            self.clicks_in_window = self.clicks_in_window.saturating_add(1);
        }

        if sprinting || self.clicks_in_window > cfg.max_clicks_per_second {
            return Some(InventoryFoul {
                clicks_in_window: self.clicks_in_window,
                moving_while_open: sprinting,
            });
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normal_container_clicks_are_clean() {
        let cfg = InventoryConfig::default();
        let mut inv = InventoryTracker::default();
        for i in 0..8 {
            assert_eq!(inv.on_click(20 + i * 2, false, &cfg), None);
        }
    }

    /// The first click came before the client's first tick end, on the server's clock.
    #[test]
    fn a_window_ends_when_the_clients_own_clock_takes_over() {
        let cfg = InventoryConfig::default();
        let mut inv = InventoryTracker::default();
        assert_eq!(inv.on_click(1_000_000, false, &cfg), None);
        for i in 1..100 {
            assert_eq!(inv.on_click(i * 2, false, &cfg), None, "click {i}");
        }
    }

    #[test]
    fn only_a_sprint_that_goes_on_between_clicks_is_caught() {
        let cfg = InventoryConfig::default();
        // The fouls of two clicks with these ticks between them, sprinting or not.
        let fouls = |ticks: &[bool]| {
            let mut inv = InventoryTracker::default();
            inv.tick_end(true);
            inv.arrived();
            ticks.iter().for_each(|&sprinting| inv.tick_end(sprinting));
            inv.arrived();
            // The game handles both only now, with the sprint as it is after them.
            let click = click(0, 0, 0, None);
            [(); 2].map(|()| inv.on_packet(40, click, &cfg).is_some())
        };
        assert_eq!(
            fouls(&[true, true]),
            [true, false],
            "an inventory-move cheat"
        );
        // A chest opened on the run: the click comes before the tick that stops the sprint.
        assert_eq!(fouls(&[]), [false; 2]);
        assert_eq!(fouls(&[true]), [false; 2]);
        // Closed, sprinted on and opened again.
        assert_eq!(fouls(&[false, true, true, true, false]), [false; 2]);
        assert_eq!(fouls(&[false, true, true, true]), [false; 2]);
    }

    fn click(slot: i16, button: i8, input: i32, item: Option<&str>) -> ContainerClick<'_> {
        ContainerClick {
            slot,
            button,
            input,
            item,
        }
    }

    /// The fouls of `clicks`, all in one tick.
    fn fouls<'a>(clicks: impl IntoIterator<Item = ContainerClick<'a>>) -> usize {
        let cfg = InventoryConfig::default();
        let mut inv = InventoryTracker::default();
        clicks
            .into_iter()
            .filter(|&c| inv.on_packet(20, c, &cfg).is_some())
            .count()
    }

    #[test]
    fn a_drag_counts_once() {
        for button in [0, 4] {
            let drag = || {
                let slots = (0..54).map(move |slot| click(slot, button + 1, QUICK_CRAFT, None));
                [click(-999, button, QUICK_CRAFT, None)]
                    .into_iter()
                    .chain(slots)
                    .chain([click(-999, button + 2, QUICK_CRAFT, None)])
            };
            assert_eq!(fouls(drag()), 0);
            // The limit is on drags, then: 20 of them pass and each one after is a foul.
            assert_eq!(fouls((0..23).flat_map(|_| drag())), 3);
        }
    }

    #[test]
    fn a_shift_double_click_counts_once() {
        let moves = |item: fn(i16) -> &'static str| {
            fouls((0..54).map(move |slot| click(slot, 0, QUICK_MOVE, Some(item(slot)))))
        };
        assert_eq!(moves(|_| "minecraft:stone"), 0);
        // A chest emptied in one tick, whatever it holds, is no double-click.
        assert_eq!(
            moves(|slot| ["minecraft:stone", "minecraft:dirt"][slot as usize % 2]),
            34
        );
        // Nor are quick moves of one item spread over the second.
        let cfg = InventoryConfig::default();
        let mut inv = InventoryTracker::default();
        let spread = (0..30).filter(|&i| {
            let c = click(i, 0, QUICK_MOVE, Some("minecraft:stone"));
            inv.on_packet(20 + u64::from(i.unsigned_abs()) / 2, c, &cfg)
                .is_some()
        });
        assert_eq!(spread.count(), 0, "two of a tick are one action");
        let spread = (0..30).filter(|&i| {
            let item = ["minecraft:stone", "minecraft:dirt"][i as usize % 2];
            let c = click(i, 0, QUICK_MOVE, Some(item));
            inv.on_packet(60 + u64::from(i.unsigned_abs()) / 2, c, &cfg)
                .is_some()
        });
        assert_eq!(spread.count(), 10);
    }

    #[test]
    fn a_held_key_counts_once() {
        for input in [SWAP, THROW] {
            assert_eq!(fouls((0..30).map(|_| click(5, 0, input, None))), 0);
            assert_eq!(fouls((0..30).map(|slot| click(slot, 0, input, None))), 10);
        }
        assert_eq!(fouls((0..30).map(|_| click(5, 0, 0, None))), 10);
    }
}

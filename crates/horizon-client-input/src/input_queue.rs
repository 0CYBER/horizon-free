//! The engine's input queues: the key presses and clicks that wait between the event that adds
//! them (a key, a button, a pad, the agent socket, a mod's `click_mapping`) and the client tick
//! that acts on them. A tick takes a bounded number of entries, oldest first, and leaves the rest
//! queued for the next tick; a full queue refuses a new entry and says so in the log once. Human
//! input reaches neither bound, so it acts in the same order and on the same tick as it would on an
//! unbounded queue; only input added in a loop is spread over several ticks.

/// The bounds of one queue.
#[derive(Clone, Copy, Debug)]
pub struct QueueLimits {
    /// The queue's name in the log line of a refusal.
    pub name: &'static str,
    /// The most entries it holds: one more is refused.
    pub max_len: usize,
    /// The most entries one tick takes.
    pub per_tick: usize,
}

/// A full queue refused an entry: the first refusal of each queue is logged, the others are not.
pub(crate) fn refuse(logged: &mut bool, limits: QueueLimits) {
    if !std::mem::replace(logged, true) {
        log::warn!(
            "input queue {} is full at {} entries: further entries are refused",
            limits.name,
            limits.max_len
        );
    }
}

/// A first-in, first-out queue of entries, bounded by its [`QueueLimits`].
#[derive(Debug)]
pub struct InputQueue<T> {
    entries: Vec<T>,
    limits: QueueLimits,
    refused: bool,
}

impl<T> InputQueue<T> {
    pub const fn new(limits: QueueLimits) -> Self {
        Self {
            entries: Vec::new(),
            limits,
            refused: false,
        }
    }
    /// Queue `entry` behind the others; at the maximum it is refused, as a key pressed with a full
    /// keyboard buffer is lost.
    pub fn push(&mut self, entry: T) {
        if self.entries.len() >= self.limits.max_len {
            refuse(&mut self.refused, self.limits);
        } else {
            self.entries.push(entry);
        }
    }
    /// The entries this tick acts on, oldest first, at most `per_tick` of them. The rest stay
    /// queued, and an entry pushed while the caller works through these waits behind them.
    pub fn take_tick(&mut self) -> Vec<T> {
        let rest = if self.entries.len() > self.limits.per_tick {
            self.entries.split_off(self.limits.per_tick)
        } else {
            Vec::new()
        };
        std::mem::replace(&mut self.entries, rest)
    }
    /// Drop every entry (a screen opened: `KeyMapping.releaseAll`).
    pub fn clear(&mut self) {
        self.entries.clear();
    }
    /// The queued entries, oldest first.
    pub fn entries(&self) -> &[T] {
        &self.entries
    }
}

/// The clicks of one button waiting for the tick: a count, bounded as a queue is.
#[derive(Clone, Copy, Debug)]
pub struct ClickQueue {
    count: u32,
    limits: QueueLimits,
    refused: bool,
}

impl ClickQueue {
    pub const fn new(limits: QueueLimits) -> Self {
        Self {
            count: 0,
            limits,
            refused: false,
        }
    }
    fn max(&self) -> u32 {
        u32::try_from(self.limits.max_len).unwrap_or(u32::MAX)
    }
    /// One more click; at the maximum it is refused.
    pub fn press(&mut self) {
        self.add(1);
    }
    fn add(&mut self, clicks: u32) {
        let count = self.count.saturating_add(clicks).min(self.max());
        if count - self.count < clicks {
            refuse(&mut self.refused, self.limits);
        }
        self.count = count;
    }
    /// The clicks this tick acts on, at most `per_tick`; the rest stay queued.
    pub fn take_tick(&mut self) -> u32 {
        let taken = self
            .count
            .min(u32::try_from(self.limits.per_tick).unwrap_or(u32::MAX));
        self.count -= taken;
        taken
    }
    /// Add the clicks of `other`, queued after these.
    pub fn merge(&mut self, other: Self) {
        self.refused |= other.refused;
        self.add(other.count);
    }
    /// Drop every click.
    pub fn clear(&mut self) {
        self.count = 0;
    }
    /// Replace the queued count, respecting the same bound and diagnostic as
    /// `press`/`merge`. Used when a native hook replaces this tick's input.
    pub fn set_count(&mut self, count: u32) {
        let clamped = count.min(self.max());
        if clamped < count {
            refuse(&mut self.refused, self.limits);
        }
        self.count = clamped;
    }
    /// The queued clicks.
    pub fn count(&self) -> u32 {
        self.count
    }
}

/// The number of hotbar slots (`keyHotbarSlots[0..9]`).
pub const HOTBAR_SLOTS: usize = 9;

/// Click counts for the nine hotbar number keys (`keyHotbarSlots[0..9]`).
///
/// Mirrors vanilla `Minecraft.handleKeybinds`: each tick visits slots `0..9` in ascending order
/// and calls `consumeClick()` at most once per key, leaving additional clicks for later ticks.
/// Repeated drains within the same tick (before pick, drop, swap or inventory) do not consume the
/// same slot a second time until [`end_tick`](Self::end_tick) marks the tick boundary.
#[derive(Clone, Copy, Debug)]
pub struct HotbarQueue {
    slots: [ClickQueue; HOTBAR_SLOTS],
    next_slot: usize,
}

impl HotbarQueue {
    pub const fn new(limits: QueueLimits) -> Self {
        let per_slot = QueueLimits {
            per_tick: 1,
            ..limits
        };
        Self {
            slots: [ClickQueue::new(per_slot); HOTBAR_SLOTS],
            next_slot: 0,
        }
    }
    /// Queue one click for hotbar slot `slot` (`0..9`); out-of-range slots are ignored.
    pub fn push(&mut self, slot: usize) {
        if let Some(queue) = self.slots.get_mut(slot) {
            queue.press();
        }
    }
    /// Slots clicked this tick in ascending slot order (`0..9`), consuming at most one click per
    /// key per tick; additional clicks stay queued for subsequent ticks even if `take_tick` is
    /// called more than once before [`end_tick`](Self::end_tick).
    pub fn take_tick(&mut self) -> Vec<usize> {
        let mut selected = Vec::new();
        // Early drains must never revisit a lower slot in the same tick.
        for (slot, queue) in self.slots.iter_mut().enumerate().skip(self.next_slot) {
            if queue.take_tick() > 0 {
                self.next_slot = slot + 1;
                selected.push(slot);
            }
        }
        selected
    }
    /// End the current tick so queued repeat clicks can act on the next tick.
    pub fn end_tick(&mut self) {
        self.next_slot = 0;
    }
    /// Drop every queued click across all nine slots (`KeyMapping.releaseAll`).
    pub fn clear(&mut self) {
        for queue in &mut self.slots {
            queue.clear();
        }
        self.next_slot = 0;
    }
    /// Queued clicks for `slot` (`0` if out of range).
    pub fn count(&self, slot: usize) -> u32 {
        self.slots.get(slot).map_or(0, ClickQueue::count)
    }
    /// Total queued clicks across all nine slots.
    pub fn total(&self) -> usize {
        self.slots.iter().map(|q| q.count() as usize).sum()
    }
    /// Whether no hotbar clicks are queued.
    pub fn is_empty(&self) -> bool {
        self.slots.iter().all(|q| q.count() == 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SMALL: QueueLimits = QueueLimits {
        name: "test",
        max_len: 8,
        per_tick: 3,
    };

    /// Each tick takes three, oldest first; the rest wait, and an entry queued while a tick works
    /// waits behind them. The ninth entry of a full queue is refused.
    #[test]
    fn a_tick_takes_its_bound_oldest_first_and_a_full_queue_refuses() {
        let mut queue = InputQueue::new(SMALL);
        for entry in 0..9 {
            queue.push(entry);
        }
        assert_eq!(queue.entries(), [0, 1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(queue.take_tick(), [0, 1, 2]);
        queue.push(100);
        assert_eq!(queue.take_tick(), [3, 4, 5]);
        assert_eq!(queue.take_tick(), [6, 7, 100]);
        assert_eq!(queue.take_tick(), Vec::<i32>::new());
    }

    /// A click count stops at its maximum, pressed or merged, and a tick takes three at most.
    #[test]
    fn a_click_count_stops_at_its_maximum() {
        let mut clicks = ClickQueue::new(SMALL);
        for _ in 0..9 {
            clicks.press();
        }
        assert_eq!(clicks.count(), 8);
        assert_eq!(clicks.take_tick(), 3);
        let mut more = ClickQueue::new(SMALL);
        more.count = 7;
        clicks.merge(more);
        assert_eq!(clicks.count(), 8);
        let mut huge = ClickQueue::new(QueueLimits {
            max_len: usize::MAX,
            ..SMALL
        });
        huge.count = u32::MAX - 1;
        huge.press();
        huge.press();
        assert_eq!(huge.count(), u32::MAX);
    }

    #[test]
    fn set_count_clamps_to_max_and_preserves_counts_within_bound() {
        let mut clicks = ClickQueue::new(SMALL);
        clicks.set_count(5);
        assert_eq!(clicks.count(), 5);
        assert!(!clicks.refused);

        clicks.set_count(100);
        assert_eq!(clicks.count(), 8);
        assert!(clicks.refused);

        clicks.set_count(0);
        assert_eq!(clicks.count(), 0);
    }

    /// Hotbar number keys process slots 0..9 in ascending order (regardless of press order) and
    /// consume at most one click per key each tick, leaving extra clicks for later ticks.
    #[test]
    fn hotbar_queue_processes_ascending_once_per_key_per_tick() {
        let mut hotbar = HotbarQueue::new(SMALL);
        hotbar.push(6);
        hotbar.push(1);
        hotbar.push(1);
        hotbar.push(4);
        hotbar.push(9); // out of range: ignored
        assert_eq!(hotbar.total(), 4);
        assert_eq!(hotbar.take_tick(), [1, 4, 6]);
        // Repeated drains in the same tick (e.g. before drop/swap/pick) must not consume the
        // remaining repeat of slot 1 until `end_tick()`.
        assert_eq!(hotbar.take_tick(), Vec::<usize>::new());
        assert_eq!(hotbar.count(1), 1);
        hotbar.push(0);
        hotbar.push(8);
        assert_eq!(hotbar.take_tick(), [8]);
        hotbar.end_tick();
        assert_eq!(hotbar.take_tick(), [0, 1]);
        assert!(hotbar.is_empty());
        hotbar.end_tick();
        assert_eq!(hotbar.take_tick(), Vec::<usize>::new());
    }
}

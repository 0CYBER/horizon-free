//! Deadline index whose traversal matches the pinned fastutil long map. Heap
//! insertion order decides exact ties between chunk heads after save loading.
#[derive(Clone, Debug)]
pub(super) struct DeadlineIndex {
    keys: Vec<i64>,
    values: Vec<i64>,
    /// One bit per nonzero slot. Within each word the lowest bit is visited first.
    occupied: Vec<u64>,
    zero: bool,
    size: usize,
    /// Conservative lower bound on all stored deadlines (`i64::MAX` when empty).
    /// Lowered on every `put`, reset to `i64::MAX` when `remove` empties the map,
    /// and tightened to the exact minimum on every `visit`.
    min_deadline: i64,
}
fn mix(key: i64) -> usize {
    let mut value = (key as u64).wrapping_mul(0x9e3779b97f4a7c15);
    value ^= value >> 32;
    (value ^ (value >> 16)) as usize
}
impl Default for DeadlineIndex {
    fn default() -> Self {
        Self {
            keys: vec![0; 33],
            values: vec![0; 33],
            occupied: vec![0],
            zero: false,
            size: 0,
            min_deadline: i64::MAX,
        }
    }
}
impl DeadlineIndex {
    fn bit(slot: usize) -> u64 {
        1 << (63 - slot % 64)
    }
    fn capacity(&self) -> usize {
        self.keys.len() - 1
    }
    fn find(&self, key: i64) -> usize {
        if key == 0 {
            return self.capacity();
        }
        let mask = self.capacity() - 1;
        let mut slot = mix(key) & mask;
        while self.keys[slot] != 0 && self.keys[slot] != key {
            slot = (slot + 1) & mask;
        }
        slot
    }
    pub(super) fn put(&mut self, key: i64, value: i64) {
        let slot = self.find(key);
        let exists = if key == 0 {
            self.zero
        } else {
            self.keys[slot] != 0
        };
        self.values[slot] = value;
        self.min_deadline = self.min_deadline.min(value);
        if exists {
            return;
        }
        self.keys[slot] = key;
        if key == 0 {
            self.zero = true;
        } else {
            self.occupied[slot / 64] |= Self::bit(slot);
        }
        let old_size = self.size;
        self.size += 1;
        if old_size >= self.capacity() * 3 / 4 {
            self.rehash(self.capacity() * 2);
        }
    }
    fn rehash(&mut self, capacity: usize) {
        let old_keys = std::mem::replace(&mut self.keys, vec![0; capacity + 1]);
        let old_values = std::mem::replace(&mut self.values, vec![0; capacity + 1]);
        self.occupied = vec![0; capacity.div_ceil(64)];
        for slot in (0..old_keys.len() - 1).rev() {
            if old_keys[slot] == 0 {
                continue;
            }
            let destination = self.find(old_keys[slot]);
            self.keys[destination] = old_keys[slot];
            self.values[destination] = old_values[slot];
            self.occupied[destination / 64] |= Self::bit(destination);
        }
        self.values[capacity] = *old_values.last().unwrap();
    }
    fn shift_keys(&mut self, mut hole: usize, mut wrapped: Option<&mut Vec<i64>>) {
        let mask = self.capacity() - 1;
        loop {
            let mut slot = (hole + 1) & mask;
            loop {
                let key = self.keys[slot];
                if key == 0 {
                    self.keys[hole] = 0;
                    // All the intermediate holes were refilled.
                    self.occupied[hole / 64] &= !Self::bit(hole);
                    return;
                }
                let home = mix(key) & mask;
                let crosses = if hole <= slot {
                    hole >= home || home > slot
                } else {
                    hole >= home && home > slot
                };
                if crosses {
                    break;
                }
                slot = (slot + 1) & mask;
            }
            if slot < hole
                && let Some(wrapped) = wrapped.as_deref_mut()
            {
                wrapped.push(self.keys[slot]);
            }
            self.keys[hole] = self.keys[slot];
            self.values[hole] = self.values[slot];
            hole = slot;
        }
    }
    pub(super) fn remove(&mut self, key: i64) {
        let slot = self.find(key);
        if key == 0 {
            if !self.zero {
                return;
            }
            self.zero = false;
        } else {
            if self.keys[slot] == 0 {
                return;
            }
            self.shift_keys(slot, None);
        }
        self.size -= 1;
        if self.size == 0 {
            self.min_deadline = i64::MAX;
        }
        if self.capacity() > 32 && self.size < self.capacity() * 3 / 16 {
            self.rehash(self.capacity() / 2);
        }
    }
    pub(super) fn has_due(&self, game_time: i64) -> bool {
        self.size > 0 && self.min_deadline <= game_time
    }
    /// Visit in vanilla iterator order. The callback updates the deadline and
    /// returns true to remove the entry. Regular iterator removal does not shrink.
    pub(super) fn visit(&mut self, mut action: impl FnMut(i64, &mut i64) -> bool) {
        let mut wrapped = Vec::new();
        let mut next_min = i64::MAX;
        if self.zero {
            let slot = self.capacity();
            if action(0, &mut self.values[slot]) {
                self.zero = false;
                self.size -= 1;
            } else {
                next_min = self.values[slot];
            }
        }
        // Descending slot order, skipping holes without branching on every key.
        for word in (0..self.occupied.len()).rev() {
            let mut bits = self.occupied[word];
            while bits != 0 {
                let slot = word * 64 + (63 - bits.trailing_zeros()) as usize;
                bits &= bits - 1;
                if action(self.keys[slot], &mut self.values[slot]) {
                    self.shift_keys(slot, Some(&mut wrapped));
                    self.size -= 1;
                    // A shift across the end can free an unvisited slot in this word.
                    bits &= self.occupied[word];
                } else {
                    next_min = next_min.min(self.values[slot]);
                }
            }
        }
        // Keys shifted from low slots into slots already visited are last, in shift order.
        for key in wrapped {
            let slot = self.find(key);
            if action(key, &mut self.values[slot]) {
                self.remove(key);
            } else {
                next_min = next_min.min(self.values[slot]);
            }
        }
        self.min_deadline = next_min;
    }
}

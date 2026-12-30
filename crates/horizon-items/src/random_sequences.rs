//! `RandomSequences`: the named random streams `/random` draws from.
use horizon_core::identifier::full;
use horizon_core::position::BlockPos;
use horizon_core::random::{
    InvalidBound, PositionalRandom, RandomSource, XoroshiroPositionalRandom, XoroshiroRandom,
    mix_stafford13, seed_from_hash,
};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

const GOLDEN_RATIO: u64 = 0x9e37_79b9_7f4a_7c15;
const SILVER_RATIO: u64 = 0x6a09_e667_f3bc_c909;

/// Regions and open menus refer to the level's streams. A region can be carved
/// while another is still out, so neither its slot nor a snapshot identifies
/// the next draw. A normal clone remains an independent snapshot.
#[derive(Default, Debug)]
pub struct RandomSequences {
    data: Arc<Mutex<Data>>,
    current: Option<Sequence>,
}

impl Clone for RandomSequences {
    fn clone(&self) -> Self {
        Self::new(self.data.lock().unwrap().clone())
    }
}

#[derive(Clone, Debug)]
struct Data {
    salt: i32,
    include_world_seed: bool,
    include_sequence_id: bool,
    sequences: BTreeMap<Arc<str>, XoroshiroRandom>,
    dirty: bool,
}

impl Default for Data {
    fn default() -> Self {
        Self {
            salt: 0,
            include_world_seed: true,
            include_sequence_id: true,
            sequences: BTreeMap::new(),
            dirty: false,
        }
    }
}

/// `RandomSequence.createSequence`.
fn create(id: &str, world_seed: i64, salt: i32, world: bool, with_id: bool) -> XoroshiroRandom {
    let seed = (if world { world_seed } else { 0 }) ^ i64::from(salt);
    let mut lo = seed as u64 ^ SILVER_RATIO;
    let mut hi = lo.wrapping_add(GOLDEN_RATIO);
    if with_id {
        let [a, b] = seed_from_hash(id);
        lo ^= a;
        hi ^= b;
    }
    XoroshiroRandom::from_state(mix_stafford13(lo), mix_stafford13(hi))
}

impl Data {
    fn stream(&mut self, id: &Arc<str>, seed: i64) -> &mut XoroshiroRandom {
        self.sequences.entry(id.clone()).or_insert_with(|| {
            create(
                id,
                seed,
                self.salt,
                self.include_world_seed,
                self.include_sequence_id,
            )
        })
    }

    fn snapshot(&self, id: &str, seed: i64) -> XoroshiroRandom {
        self.sequences.get(id).cloned().unwrap_or_else(|| {
            create(
                id,
                seed,
                self.salt,
                self.include_world_seed,
                self.include_sequence_id,
            )
        })
    }

    /// `RandomSequences.CODEC` (`random_sequences.dat`'s data).
    pub fn to_nbt(&self) -> horizon_core::nbt::Tag {
        use horizon_core::nbt::Tag;
        let sequences = self
            .sequences
            .iter()
            .map(|(id, r)| {
                let (lo, hi) = r.state_words();
                (
                    id.as_ref(),
                    Tag::compound([("source", Tag::LongArray(vec![lo as i64, hi as i64]))]),
                )
            })
            .collect::<Vec<_>>();
        Tag::compound([
            ("salt", Tag::Int(self.salt)),
            (
                "include_world_seed",
                Tag::Byte(i8::from(self.include_world_seed)),
            ),
            (
                "include_sequence_id",
                Tag::Byte(i8::from(self.include_sequence_id)),
            ),
            ("sequences", Tag::compound(sequences)),
        ])
    }
    pub fn from_nbt(tag: &horizon_core::nbt::Tag) -> Self {
        use horizon_core::nbt::Tag;
        let int = |k: &str| match tag.get(k) {
            Some(Tag::Int(v)) => Some(*v),
            Some(Tag::Byte(v)) => Some(i32::from(*v)),
            _ => None,
        };
        let mut out = Self {
            salt: int("salt").unwrap_or(0),
            include_world_seed: int("include_world_seed").unwrap_or(1) != 0,
            include_sequence_id: int("include_sequence_id").unwrap_or(1) != 0,
            sequences: BTreeMap::new(),
            dirty: false,
        };
        if let Some(Tag::Compound(c)) = tag.get("sequences") {
            for (id, v) in c {
                let words = match v.get("source") {
                    Some(Tag::LongArray(a)) if a.len() == 2 => Some((a[0] as u64, a[1] as u64)),
                    Some(Tag::List(l)) if l.len() == 2 => match (&l[0], &l[1]) {
                        (Tag::Long(a), Tag::Long(b)) => Some((*a as u64, *b as u64)),
                        _ => None,
                    },
                    _ => None,
                };
                if let Some((lo, hi)) = words {
                    let random = XoroshiroRandom::from_state(lo, hi);
                    let kept = id.to_string_lossy();
                    let id = full(&kept).into_owned();
                    // An older save can hold a sequence under both names: the full one stays.
                    if *id == *kept {
                        out.sequences.insert(id.into(), random);
                    } else {
                        out.sequences.entry(id.into()).or_insert(random);
                    }
                }
            }
        }
        out
    }
}

/// `RandomSequences.DirtyMarkingRandomSource`. Cloning a menu or borrowing
/// the same name twice must never make a second copy of the random state.
/// Lock for just one draw: a loot callback can itself use the same stream.
#[derive(Clone, Debug)]
pub struct Sequence {
    data: Arc<Mutex<Data>>,
    id: Arc<str>,
    seed: i64,
    staged: Option<Box<(XoroshiroRandom, XoroshiroRandom)>>,
}

impl Sequence {
    fn draw<T>(&mut self, f: impl FnOnce(&mut XoroshiroRandom) -> T) -> T {
        if let Some(pair) = &mut self.staged {
            return f(&mut pair.1);
        }
        let mut data = self.data.lock().unwrap();
        data.dirty = true;
        f(data.stream(&self.id, self.seed))
    }

    pub fn state_words(&self) -> (u64, u64) {
        if let Some(pair) = &self.staged {
            return pair.1.state_words();
        }
        self.data
            .lock()
            .unwrap()
            .snapshot(&self.id, self.seed)
            .state_words()
    }

    /// A mod can take a merchant result, then reject the whole slot edit.
    /// Only the cloned menu sees these draws until the edit is accepted.
    pub fn stage(&mut self) {
        let before = self.data.lock().unwrap().snapshot(&self.id, self.seed);
        self.staged = Some(Box::new((before.clone(), before)));
    }

    /// Commit all the menu's changed streams together. If another region
    /// drew from one in the meantime, refuse the stale edit as a whole.
    pub fn commit_staged(menu: &mut BTreeMap<String, Self>) -> bool {
        let Some(first) = menu.values().next() else {
            return true;
        };
        let level = first.data.clone();
        let mut data = level.lock().unwrap();
        for seq in menu.values() {
            if let Some(pair) = &seq.staged
                && pair.0 != pair.1
                && (!Arc::ptr_eq(&seq.data, &level) || data.snapshot(&seq.id, seq.seed) != pair.0)
            {
                return false;
            }
        }
        for seq in menu.values_mut() {
            if let Some(pair) = seq.staged.take()
                && pair.0 != pair.1
            {
                data.sequences.insert(seq.id.clone(), pair.1);
                data.dirty = true;
            }
        }
        true
    }

    fn detached(random: XoroshiroRandom) -> Self {
        let mut data = Data::default();
        data.sequences.insert("".into(), random);
        Self {
            data: Arc::new(Mutex::new(data)),
            id: "".into(),
            seed: 0,
            staged: None,
        }
    }
}

impl RandomSource for Sequence {
    type Positional = SequencePositional;
    fn set_seed(&mut self, seed: i64) {
        self.draw(|r| r.set_seed(seed))
    }
    fn next_int(&mut self) -> i32 {
        self.draw(RandomSource::next_int)
    }
    fn next_int_bound(&mut self, bound: i32) -> Result<i32, InvalidBound> {
        if bound <= 0 {
            return Err(InvalidBound);
        }
        self.draw(|r| r.next_int_bound(bound))
    }
    fn next_long(&mut self) -> i64 {
        self.draw(RandomSource::next_long)
    }
    fn next_boolean(&mut self) -> bool {
        self.draw(RandomSource::next_boolean)
    }
    fn next_float(&mut self) -> f32 {
        self.draw(RandomSource::next_float)
    }
    fn next_double(&mut self) -> f64 {
        self.draw(RandomSource::next_double)
    }
    fn next_gaussian(&mut self) -> f64 {
        self.draw(RandomSource::next_gaussian)
    }
    fn fork(&mut self) -> Self {
        Self::detached(self.draw(RandomSource::fork))
    }
    fn fork_positional(&mut self) -> Self::Positional {
        SequencePositional(self.draw(RandomSource::fork_positional))
    }
}

pub struct SequencePositional(XoroshiroPositionalRandom);
impl PositionalRandom for SequencePositional {
    type Source = Sequence;
    fn at(&self, pos: BlockPos) -> Sequence {
        Sequence::detached(self.0.at(pos))
    }
    fn from_seed(&self, seed: i64) -> Sequence {
        Sequence::detached(self.0.from_seed(seed))
    }
    fn from_hash_of(&self, name: &str) -> Sequence {
        Sequence::detached(self.0.from_hash_of(name))
    }
    fn from_hash_of_utf16(&self, name: &[u16]) -> Sequence {
        Sequence::detached(self.0.from_hash_of_utf16(name))
    }
}

impl RandomSequences {
    fn new(data: Data) -> Self {
        Self {
            data: Arc::new(Mutex::new(data)),
            current: None,
        }
    }

    /// The level and all its workers draw from the same saved data. Landing
    /// a worker only drops a handle, even if it drew from a different id.
    pub fn split(&self, n: usize) -> Vec<Self> {
        (0..n)
            .map(|_| Self {
                data: self.data.clone(),
                current: None,
            })
            .collect()
    }

    pub fn get(&mut self, id: &str, world_seed: i64) -> &mut Sequence {
        let handle = self.lend(id, world_seed);
        self.data.lock().unwrap().stream(&handle.id, world_seed);
        self.current.insert(handle)
    }

    /// A menu may never use this level's trade set. Resolve the name when
    /// it actually draws, including after a /random reset.
    pub fn lend(&self, id: &str, world_seed: i64) -> Sequence {
        Sequence {
            data: self.data.clone(),
            id: full(id).as_ref().into(),
            seed: world_seed,
            staged: None,
        }
    }

    pub fn new_dirty() -> Self {
        Self::new(Data {
            dirty: true,
            ..Data::default()
        })
    }

    /// Retry after a failed write without restoring an older snapshot over later draws.
    pub fn mark_dirty(&mut self) {
        self.data.lock().unwrap().dirty = true;
    }

    pub fn take_dirty_nbt(&mut self) -> Option<horizon_core::nbt::Tag> {
        let mut data = self.data.lock().unwrap();
        std::mem::take(&mut data.dirty).then(|| data.to_nbt())
    }

    pub fn to_nbt(&self) -> horizon_core::nbt::Tag {
        self.data.lock().unwrap().to_nbt()
    }

    pub fn from_nbt(tag: &horizon_core::nbt::Tag) -> Self {
        Self::new(Data::from_nbt(tag))
    }

    pub fn ids(&self) -> Vec<String> {
        self.data
            .lock()
            .unwrap()
            .sequences
            .keys()
            .map(ToString::to_string)
            .collect()
    }
    pub fn clear(&mut self) -> usize {
        let mut data = self.data.lock().unwrap();
        let n = data.sequences.len();
        data.sequences.clear();
        n
    }
    pub fn reset_all(
        &mut self,
        salt: i32,
        include_world_seed: bool,
        include_sequence_id: bool,
    ) -> usize {
        let mut data = self.data.lock().unwrap();
        data.salt = salt;
        data.include_world_seed = include_world_seed;
        data.include_sequence_id = include_sequence_id;
        let n = data.sequences.len();
        data.sequences.clear();
        n
    }
    pub fn reset(&mut self, id: &str, world_seed: i64) {
        let mut data = self.data.lock().unwrap();
        let random = create(
            id,
            world_seed,
            data.salt,
            data.include_world_seed,
            data.include_sequence_id,
        );
        data.sequences.insert(id.into(), random);
    }
    pub fn reset_with(&mut self, id: &str, world_seed: i64, salt: i32, w: bool, i: bool) {
        self.data
            .lock()
            .unwrap()
            .sequences
            .insert(id.into(), create(id, world_seed, salt, w, i));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::random::RandomSource;

    /// A resident region's draws are the level's once it lands: the next split carries on after them, and the
    /// save has them; a region that drew nothing changes nothing.
    #[test]
    fn a_landed_region_leaves_its_draws_with_the_level() {
        let mut level = RandomSequences::default();
        level.get("minecraft:x", 42).next_int_bound(10).unwrap();
        assert!(level.take_dirty_nbt().is_some());
        let mut parts = level.split(3);
        parts.remove(0);
        let before = level.to_nbt();
        drop(parts.remove(1));
        assert_eq!(level.to_nbt(), before);
        assert!(level.take_dirty_nbt().is_none());
        // Region 1 draws (and makes a stream of its own); region 2 does not.
        let drawn = parts[0]
            .get("minecraft:y", 42)
            .next_int_bound(1_000_000)
            .unwrap();
        parts[0]
            .get("minecraft:x", 42)
            .next_int_bound(1_000_000)
            .unwrap();
        let mut resumed = parts[0].clone();
        drop(parts);
        assert!(level.take_dirty_nbt().is_some());
        let next = level
            .get("minecraft:x", 42)
            .next_int_bound(1_000_000)
            .unwrap();
        let expected = resumed
            .get("minecraft:x", 42)
            .next_int_bound(1_000_000)
            .unwrap();
        assert_eq!(next, expected);
        assert!(level.ids().contains(&"minecraft:y".to_owned()));
        let _ = drawn;
    }

    /// The first region carries on the sequences' own draws; the others draw differently from each other.
    #[test]
    fn regions_draw_apart_and_the_first_carries_on() {
        let mut sequences = RandomSequences::default();
        sequences.get("minecraft:x", 42);
        let mut own = sequences.clone();
        let expected = own
            .get("minecraft:x", 42)
            .next_int_bound(1_000_000)
            .unwrap();
        let mut parts = sequences.split(3);
        let draws: Vec<i32> = parts
            .iter_mut()
            .map(|p| p.get("minecraft:x", 42).next_int_bound(1_000_000).unwrap())
            .collect();
        assert_eq!(draws[0], expected);
        assert_ne!(draws[1], draws[0]);
        assert_ne!(draws[2], draws[1]);
        drop(parts);
        for &draw in &draws[1..] {
            assert_eq!(
                draw,
                own.get("minecraft:x", 42)
                    .next_int_bound(1_000_000)
                    .unwrap()
            );
        }
        let next = sequences
            .get("minecraft:x", 42)
            .next_int_bound(1_000_000)
            .unwrap();
        let again = own
            .get("minecraft:x", 42)
            .next_int_bound(1_000_000)
            .unwrap();
        assert_eq!(next, again);
    }

    /// `Identifier.CODEC`: a sequence named without a namespace is `minecraft`'s, so
    /// `/random reset` finds it, also when an older save kept it as written.
    #[test]
    fn a_sequence_without_a_namespace_is_minecrafts() {
        let mut sequences = RandomSequences::default();
        let first = sequences.get("x", 42).next_long();
        assert_eq!(sequences.ids(), ["minecraft:x"]);
        sequences.reset("minecraft:x", 42);
        assert_eq!(sequences.get(":x", 42).next_long(), first);
        let stream = sequences.data.lock().unwrap().sequences["minecraft:x"].clone();
        let mut old = Data::default();
        old.sequences.insert("x".into(), stream);
        let loaded = RandomSequences::from_nbt(&old.to_nbt());
        assert_eq!(loaded.ids(), ["minecraft:x"]);
        // A trade set's sequence, which a merchant borrows.
        let lent = sequences.lend("x", 42);
        assert_eq!(sequences.ids(), ["minecraft:x"]);
        drop(lent);
        assert_eq!(sequences.ids(), ["minecraft:x"]);
    }

    /// An older save can hold `x` and `minecraft:x`. The full name's stream stays, whichever of
    /// the two the save lists first.
    #[test]
    fn a_full_name_wins_over_a_short_one_in_an_older_save() {
        for short in ["a", "z", ":a"] {
            let long = full(short).into_owned();
            let stream = |seed| create("minecraft:x", seed, 0, true, true);
            let mut old = Data::default();
            old.sequences.insert(short.into(), stream(1));
            old.sequences.insert(long.as_str().into(), stream(2));
            let loaded = RandomSequences::from_nbt(&old.to_nbt());
            assert_eq!(loaded.ids(), std::slice::from_ref(&long));
            assert_eq!(
                loaded.data.lock().unwrap().sequences[long.as_str()],
                stream(2),
                "{short}"
            );
        }
    }

    #[test]
    fn sequences_are_deterministic_and_resettable() {
        let mut a = RandomSequences::default();
        let first: Vec<i32> = (0..4)
            .map(|_| a.get("minecraft:x", 42).next_int_bound(100).unwrap())
            .collect();
        let mut b = RandomSequences::default();
        let again: Vec<i32> = (0..4)
            .map(|_| b.get("minecraft:x", 42).next_int_bound(100).unwrap())
            .collect();
        assert_eq!(first, again);
        // Another id or seed gives another stream.
        let other = RandomSequences::default()
            .get("minecraft:y", 42)
            .next_long();
        let same = RandomSequences::default()
            .get("minecraft:x", 42)
            .next_long();
        assert_ne!(other, same);
        // Reset restarts it.
        a.reset("minecraft:x", 42);
        assert_eq!(
            a.get("minecraft:x", 42).next_int_bound(100).unwrap(),
            first[0]
        );
        // Defaults change what new sequences start from.
        a.reset_all(7, false, false);
        a.reset("minecraft:x", 42);
        let v = a.get("minecraft:x", 1).next_long();
        let mut c = RandomSequences::default();
        c.reset_all(7, false, false);
        assert_eq!(c.get("minecraft:z", 999).next_long(), v);
        assert_eq!(a.clear(), 1);
    }
}

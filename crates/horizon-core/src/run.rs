//! A list in one piece of memory that takes an element out by moving the shorter side.
//!
//! `Vec::remove(i)` moves every element behind `i`. A list of tens of thousands of entities whose older ones leave
//! first (primed TNT going off) pays that for each of them. [`Run`] keeps the order and the single slice of a `Vec`
//! (it derefs to `[T]`), and moves the elements before `i` when they are fewer: its storage is a `VecDeque` that
//! is put back in one piece after any step that wrapped it round.
use std::collections::VecDeque;
use std::ops::{Deref, DerefMut, RangeBounds};

/// See the module. Every method keeps the elements in order, as the `Vec` method of its name does.
#[derive(Clone, Debug)]
pub struct Run<T>(VecDeque<T>);

impl<T> Default for Run<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> Run<T> {
    pub const fn new() -> Self {
        Self(VecDeque::new())
    }
    pub fn with_capacity(capacity: usize) -> Self {
        Self(VecDeque::with_capacity(capacity))
    }
    /// One piece again after a step that may have wrapped the storage round. A wrap moves every element once, so
    /// room is left for the pushes to come: a list near its capacity would wrap at every push.
    fn settle(&mut self) {
        if !self.0.as_slices().1.is_empty() {
            let len = self.0.len();
            if self.0.capacity() - len < len / 4 {
                self.0.reserve(len / 2);
            }
            self.0.make_contiguous();
        }
    }
    pub fn push(&mut self, value: T) {
        self.0.push_back(value);
        self.settle();
    }
    pub fn pop(&mut self) -> Option<T> {
        self.0.pop_back()
    }
    /// `Vec::insert`: panics when `index` is past the end.
    pub fn insert(&mut self, index: usize, value: T) {
        self.0.insert(index, value);
        self.settle();
    }
    /// `Vec::remove`: panics when `index` is out of bounds. Moves the shorter side.
    pub fn remove(&mut self, index: usize) -> T {
        let value = self.0.remove(index).expect("removal index out of bounds");
        self.settle();
        value
    }
    /// `Vec::swap_remove`: panics when `index` is out of bounds.
    pub fn swap_remove(&mut self, index: usize) -> T {
        let value = self
            .0
            .swap_remove_back(index)
            .expect("swap_remove index out of bounds");
        self.settle();
        value
    }
    pub fn truncate(&mut self, len: usize) {
        self.0.truncate(len);
    }
    pub fn clear(&mut self) {
        self.0.clear();
    }
    pub fn retain_mut(&mut self, keep: impl FnMut(&mut T) -> bool) {
        self.0.retain_mut(keep);
        self.settle();
    }
    /// `Vec::drain`, taken out at once: the elements of `range`, in order.
    pub fn drain(&mut self, range: impl RangeBounds<usize>) -> std::vec::IntoIter<T> {
        // The range goes to the list as it is: it checks both ends (an overflowing bound panics as `Vec::drain` does).
        let drained: Vec<T> = self.0.drain(range).collect();
        self.settle();
        drained.into_iter()
    }
    /// `Vec::append`: everything of `other`, in order, behind what is here.
    pub fn append(&mut self, other: &mut Self) {
        self.0.append(&mut other.0);
        self.settle();
    }
    /// `Vec::extract_if(.., take)`: the elements `take` says yes to, in order, each taken out when the iterator
    /// reaches it. An iterator dropped early leaves the elements it did not reach, and a `take` that panics leaves
    /// the element it was asked about; the order of what stays is kept either way.
    pub fn extract_if<F: FnMut(&mut T) -> bool>(&mut self, take: F) -> ExtractIf<'_, T, F> {
        ExtractIf {
            left: self.0.len(),
            kept: 0,
            moving: false,
            run: self,
            take,
        }
    }
    pub fn into_vec(self) -> Vec<T> {
        self.0.into()
    }
}

/// [`Run::extract_if`]'s iterator. Until something is taken the elements are asked about where they stand, so a
/// pass that takes nothing moves nothing. From the first one taken on, the elements not reached yet stand at the
/// front and the ones kept so far behind them: each step asks about the front element, then hands it out or moves it
/// to the back.
pub struct ExtractIf<'a, T, F: FnMut(&mut T) -> bool> {
    run: &'a mut Run<T>,
    take: F,
    /// Elements not asked about yet.
    left: usize,
    /// Elements asked about and kept.
    kept: usize,
    /// Something was taken: the kept ones now stand at the back.
    moving: bool,
}
impl<T, F: FnMut(&mut T) -> bool> Iterator for ExtractIf<'_, T, F> {
    type Item = T;
    fn next(&mut self) -> Option<T> {
        while !self.moving && self.left > 0 {
            let taken = (self.take)(self.run.0.get_mut(self.kept)?);
            self.left -= 1;
            if taken {
                // The ones kept go behind the rest, and the one taken comes to the front.
                self.run.0.rotate_left(self.kept);
                self.moving = true;
                return self.run.0.pop_front();
            }
            self.kept += 1;
        }
        while self.left > 0 {
            // Asked in place: a panic leaves the element where it stands.
            let taken = (self.take)(self.run.0.front_mut()?);
            let value = self.run.0.pop_front()?;
            self.left -= 1;
            if taken {
                return Some(value);
            }
            self.run.0.push_back(value);
            self.kept += 1;
        }
        None
    }
}
impl<T, F: FnMut(&mut T) -> bool> Drop for ExtractIf<'_, T, F> {
    fn drop(&mut self) {
        // The kept ones stand behind the ones not reached: back to the front, where they came from.
        if self.moving && self.left > 0 {
            self.run.0.rotate_right(self.kept);
        }
        self.run.settle();
    }
}

impl<T> Deref for Run<T> {
    type Target = [T];
    fn deref(&self) -> &[T] {
        let (all, rest) = self.0.as_slices();
        debug_assert!(rest.is_empty(), "a Run is in one piece between its methods");
        all
    }
}
impl<T> DerefMut for Run<T> {
    fn deref_mut(&mut self) -> &mut [T] {
        let (all, rest) = self.0.as_mut_slices();
        debug_assert!(rest.is_empty(), "a Run is in one piece between its methods");
        all
    }
}
impl<T> FromIterator<T> for Run<T> {
    fn from_iter<I: IntoIterator<Item = T>>(values: I) -> Self {
        Self(values.into_iter().collect::<Vec<T>>().into())
    }
}
impl<T> IntoIterator for Run<T> {
    type Item = T;
    type IntoIter = std::vec::IntoIter<T>;
    fn into_iter(self) -> Self::IntoIter {
        self.into_vec().into_iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn xorshift(seed: &mut u64) -> usize {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        (*seed >> 11) as usize
    }

    /// Every method leaves what the `Vec` method of its name leaves, through a long random run of them, and the
    /// list is one slice after each: pushes and removals at the front (the storage wraps round), inserts, drains,
    /// retains, extractions read to the end and dropped half way.
    #[test]
    fn every_step_leaves_what_a_vec_leaves() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let (mut run, mut vec) = (Run::new(), Vec::new());
        let mut next_value = 0u64;
        for step in 0..60_000 {
            let len = vec.len();
            let roll = xorshift(&mut seed) % 100;
            match roll {
                0..=39 => {
                    next_value += 1;
                    run.push(Box::new(next_value));
                    vec.push(Box::new(next_value));
                }
                // Mostly from the older half, as fuses run out.
                40..=69 if len > 0 => {
                    let i = xorshift(&mut seed) % len.div_ceil(2);
                    assert_eq!(run.remove(i), vec.remove(i));
                }
                70..=74 if len > 0 => {
                    let i = xorshift(&mut seed) % len;
                    assert_eq!(run.remove(i), vec.remove(i));
                }
                75..=79 => {
                    let i = xorshift(&mut seed) % (len + 1);
                    next_value += 1;
                    run.insert(i, Box::new(next_value));
                    vec.insert(i, Box::new(next_value));
                }
                80..=82 if len > 0 => {
                    let i = xorshift(&mut seed) % len;
                    assert_eq!(run.swap_remove(i), vec.swap_remove(i));
                }
                83..=84 => assert_eq!(run.pop(), vec.pop()),
                85..=86 => {
                    let n = xorshift(&mut seed) % (len + 3);
                    run.truncate(n);
                    vec.truncate(n);
                }
                87..=89 => {
                    let m = 2 + xorshift(&mut seed) % 5;
                    run.retain_mut(|v| **v % m as u64 != 0);
                    vec.retain_mut(|v| **v % m as u64 != 0);
                }
                90..=92 => {
                    let a = xorshift(&mut seed) % (len + 1);
                    let b = a + xorshift(&mut seed) % (len + 1 - a);
                    assert_eq!(
                        run.drain(a..b).collect::<Vec<_>>(),
                        vec.drain(a..b).collect::<Vec<_>>()
                    );
                }
                93..=94 => {
                    let mut more: Run<Box<u64>> = (0..xorshift(&mut seed) % 40)
                        .map(|k| Box::new(1_000_000 + k as u64))
                        .collect();
                    let mut same: Vec<Box<u64>> = more.iter().cloned().collect();
                    run.append(&mut more);
                    vec.append(&mut same);
                    assert!(more.is_empty());
                }
                95..=97 => {
                    let m = 2 + xorshift(&mut seed) % 4;
                    // Read to the end, or dropped after a few.
                    let stop = if roll == 97 {
                        xorshift(&mut seed) % 4
                    } else {
                        usize::MAX
                    };
                    let got: Vec<_> = run.extract_if(|v| **v % m as u64 == 0).take(stop).collect();
                    let want: Vec<_> = vec
                        .extract_if(.., |v| **v % m as u64 == 0)
                        .take(stop)
                        .collect();
                    assert_eq!(got, want, "step {step}");
                }
                98 if len > 300 => {
                    run.clear();
                    vec.clear();
                }
                _ => {
                    next_value += 1;
                    run.push(Box::new(next_value));
                    vec.push(Box::new(next_value));
                }
            }
            assert_eq!(&*run, &vec[..], "step {step}, roll {roll}");
            assert!(
                run.0.as_slices().1.is_empty(),
                "one piece after step {step}"
            );
        }
        assert_eq!(run.clone().into_vec(), vec);
        assert_eq!(run.into_iter().collect::<Vec<_>>(), vec);
    }

    /// A `take` that panics leaves its element and the order of the rest.
    #[test]
    fn a_panic_while_extracting_keeps_the_rest_in_order() {
        let mut run: Run<u32> = (0..10).collect();
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run.extract_if(|v| {
                assert!(*v != 6, "asked about six");
                *v % 2 == 1
            })
            .for_each(drop);
        }));
        assert!(caught.is_err());
        assert_eq!(&*run, &[0, 2, 4, 6, 7, 8, 9]);
    }

    /// An extraction that takes nothing leaves the storage where it was, with room to spare or none.
    #[test]
    fn an_extraction_that_takes_nothing_moves_nothing() {
        for spare in [0, 500] {
            let mut run = Run::with_capacity(1000 + spare);
            (0..1000u64).for_each(|v| run.push(v));
            let at = run.as_ptr();
            assert_eq!(run.extract_if(|_| false).next(), None);
            assert_eq!(run.as_ptr(), at);
            assert!(run.iter().copied().eq(0..1000));
        }
    }

    /// Removals from the older half move the elements before them, not the ones behind.
    #[test]
    fn a_removal_near_the_front_leaves_the_back_where_it_is() {
        let mut run: Run<u64> = (0..1000).collect();
        let back = run[900..].as_ptr();
        for _ in 0..200 {
            run.remove(3);
        }
        assert_eq!(run[700..].as_ptr(), back, "the back did not move");
        assert_eq!(run[0..4], [0, 1, 2, 203]);
    }
}

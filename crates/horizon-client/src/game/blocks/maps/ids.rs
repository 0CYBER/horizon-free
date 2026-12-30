//! One allocator per level, including the region games. A menu can hold an id across other
//! allocations: dropping its reservation returns only that id, never rewinds somebody else's.
use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex, PoisonError},
};

#[derive(Clone)]
pub(in crate::game) struct MapIds(Arc<Mutex<Ids>>);

struct Ids {
    allocated: i32,
    committed: i32,
    returned: BTreeSet<i32>,
}

impl MapIds {
    pub(in crate::game) fn new(last: i32) -> Self {
        Self(Arc::new(Mutex::new(Ids {
            allocated: last,
            committed: last,
            returned: BTreeSet::new(),
        })))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Ids> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(in crate::game) fn last(&self) -> i32 {
        self.lock().committed
    }

    pub(in crate::game) fn reserve(&self) -> Reservation {
        let mut ids = self.lock();
        let id = ids.returned.pop_first().unwrap_or_else(|| {
            ids.allocated += 1;
            ids.allocated
        });
        Reservation {
            pool: Some(self.clone()),
            id,
        }
    }
}

pub(in crate::game) struct Reservation {
    pool: Option<MapIds>,
    pub(in crate::game) id: i32,
}

impl Reservation {
    pub(in crate::game) fn commit(mut self) -> i32 {
        let pool = self.pool.take().expect("live map reservation");
        let mut ids = pool.lock();
        ids.committed = ids.committed.max(self.id);
        self.id
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if let Some(pool) = &self.pool {
            let mut ids = pool.lock();
            if ids.allocated == self.id {
                ids.allocated -= 1;
            } else {
                ids.returned.insert(self.id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_delayed_abort_leaves_another_regions_commit_intact() {
        let pool = MapIds::new(10);
        let other = pool.clone();
        let first = pool.reserve();
        assert_eq!(first.id, 11);
        assert_eq!(other.last(), 10);
        assert_eq!(other.reserve().commit(), 12);
        drop(first);
        assert_eq!(pool.last(), 12);
        assert_eq!(pool.reserve().commit(), 11);
        assert_eq!(other.reserve().commit(), 13);
    }
}

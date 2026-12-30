//! Tasks that wait for a thread, the more urgent first. GPUI has a queue like it for the systems it
//! knows.

use gpui::{Priority, RunnableVariant};
use std::collections::VecDeque;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

#[derive(Default)]
pub(crate) struct Tasks {
    /// High, medium and low priority.
    waiting: Mutex<[VecDeque<RunnableVariant>; 3]>,
    more: Condvar,
}

impl Tasks {
    fn waiting(&self) -> MutexGuard<'_, [VecDeque<RunnableVariant>; 3]> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn add(&self, priority: Priority, task: RunnableVariant) {
        let line = match priority {
            Priority::Medium => 1,
            Priority::Low => 2,
            _ => 0,
        };
        self.waiting()[line].push_back(task);
        self.more.notify_one();
    }

    pub(crate) fn next(&self) -> Option<RunnableVariant> {
        self.waiting().iter_mut().find_map(VecDeque::pop_front)
    }

    /// The next task, waited for if there is none.
    pub(crate) fn wait(&self) -> RunnableVariant {
        let mut waiting = self.waiting();
        loop {
            if let Some(task) = waiting.iter_mut().find_map(VecDeque::pop_front) {
                return task;
            }
            waiting = (self.more.wait(waiting)).unwrap_or_else(PoisonError::into_inner);
        }
    }
}
